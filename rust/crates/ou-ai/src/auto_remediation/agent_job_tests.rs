use chrono::{Duration, Utc};
use serde_json::{json, Value};
use uuid::Uuid;

use super::{
    hand_over, read_through_agent, silence, stored_output, wait_until_ended, AgentJob,
    HandOverError, Ran, MAX_COMMANDS_PER_HOUR, MAX_STORED_OUTPUT_CHARS,
};
use crate::auto_remediation::cloud_targets::tests::list_in_account;
use crate::auto_remediation::command_plan::{
    CommandPlan, CommandRun, CommandRunStatus, CommandStepType, PlanCommand,
};
use crate::auto_remediation::command_tools::wait_with_heartbeat;
use crate::auto_remediation::resource_type::AiResourceType;
use crate::auto_remediation::suggestion::{Suggestion, SuggestionType};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn make_command(
    step_type: CommandStepType,
    runner_id: Uuid,
    cluster_id: Option<Uuid>,
    resource_id: Option<Uuid>,
) -> Result<PlanCommand, Box<dyn std::error::Error>> {
    let mut cmd_json = json!({
        "sequence": 1,
        "stepType": step_type.as_str(),
        "runnerId": runner_id.to_string(),
        "runnerNameSnapshot": "prod-runner",
        "command": match step_type {
            CommandStepType::Kubectl => "kubectl rollout restart deployment/api -n prod",
            CommandStepType::ResourceCommand => "docker restart web",
            CommandStepType::Bash => "echo hi",
            CommandStepType::Ssh => "echo hi",
        },
        "summary": "restart",
        "reason": "fix",
        "timeoutInMs": 5000,
        "policyVerdict": "RequiresApproval",
        "wasAutoExecuted": false
    });
    if let Some(cid) = cluster_id {
        cmd_json["kubernetesClusterId"] = json!(cid.to_string());
    }
    if let Some(rid) = resource_id {
        cmd_json["resourceId"] = json!(rid.to_string());
        cmd_json["resourceType"] = json!("DockerHost");
    }
    let plan = CommandPlan::parse(Some(&json!({ "commands": [cmd_json] })))
        .ok_or("failed to parse PlanCommand")?;
    plan.commands
        .into_iter()
        .next()
        .ok_or_else(|| "empty".into())
}

fn make_suggestion(project_id: Uuid) -> Suggestion {
    Suggestion {
        id: Uuid::new_v4(),
        project_id,
        incident_id: None,
        alert_id: None,
        ai_run_id: None,
        auto_remediation_rule_id: None,
        rule_name_snapshot: None,
        suggestion_type: SuggestionType::CommandPlan,
        command_plan: None,
        mcp_tool_call_plan: None,
        verification_window_minutes: None,
        resource_type: None,
        resource_id: None,
        kubernetes_cluster_id: None,
        created_at: None,
        updated_at: None,
        approved_at: None,
        runbook_id: None,
        runbook_name_snapshot: None,
        runbook_execution_id: None,
        runbook_track_record: None,
        verification_deadline_at: None,
        verification_note: None,
        auto_resolve_on_recovery: false,
    }
}

#[test]
fn agent_job_settle_stored_output_and_silence_cover_all_variants() -> TestResult {
    let job = AgentJob {
        id: Uuid::new_v4(),
        status: "Failed".to_string(),
        exit_code: Some(1),
        output: Some("hello world ".repeat(MAX_STORED_OUTPUT_CHARS / 4)),
        error_message: None,
        was_taken: true,
        claim_deadline_at: None,
        lease_expires_at: None,
    };
    assert!(job.has_ended());
    assert!(!job.succeeded());
    assert_eq!(job.ran(), Ran::ToItsEnd);

    let mut run = CommandRun::new(CommandRunStatus::Pending);
    job.settle(&mut run, false, Utc::now());
    assert_eq!(run.status, CommandRunStatus::Failed);
    assert!(run
        .output
        .as_deref()
        .is_some_and(|s| s.contains("[output truncated]")));
    assert!(run
        .error_message
        .as_deref()
        .is_some_and(|s| s.contains("Command ended with status Failed.")));

    // Undo fallback message
    let mut undo_run = CommandRun::new(CommandRunStatus::Pending);
    job.settle(&mut undo_run, true, Utc::now());
    assert!(undo_run
        .error_message
        .as_deref()
        .is_some_and(|s| s.contains("Rollback ended with status Failed.")));

    assert_eq!(stored_output("short output"), "short output");

    // silence messages across Kubectl, ResourceCommand (Some & None resource_type), Bash, Ssh
    let rid = Uuid::new_v4();
    let k_cmd = make_command(CommandStepType::Kubectl, rid, Some(Uuid::new_v4()), None)?;
    assert!(silence(&k_cmd, true, false).contains("did not pick up"));
    assert!(silence(&k_cmd, false, true).contains("stopped responding"));
    assert!(silence(&k_cmd, false, false).contains("outlived its"));

    let mut r_cmd = make_command(
        CommandStepType::ResourceCommand,
        rid,
        None,
        Some(Uuid::new_v4()),
    )?;
    r_cmd.resource_type = Some(AiResourceType::DockerHost);
    assert!(silence(&r_cmd, true, false).contains("did not pick up"));
    r_cmd.resource_type = None;
    assert!(silence(&r_cmd, false, true).contains("resource's AI agent"));

    let b_cmd = make_command(CommandStepType::Bash, rid, None, None)?;
    assert!(silence(&b_cmd, false, false).contains("prod-runner"));
    Ok(())
}

#[tokio::test]
async fn agent_job_pg_of_run_wait_timeout_read_and_hand_over_cover_branches() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let suffix = project_id.simple().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
           VALUES ($1, 1, 'AJ Proj', $2, true)"#,
    )
    .bind(project_id)
    .bind(format!("aj-proj-{suffix}"))
    .execute(&pool)
    .await?;

    let fix = make_suggestion(project_id);
    // Insert suggestion row so FK references (if any) succeed
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "suggestionType", "status", "executionMode")
           VALUES ($1, 1, $2, 'CommandPlan', 'Approved', 'Suggest')"#,
    )
    .bind(fix.id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // of_run with invalid runner_job_id -> Ok(None); with no runner_job_id -> lookup by stepId
    let mut bad_run = CommandRun::new(CommandRunStatus::Pending);
    bad_run.runner_job_id = Some("not-a-uuid".to_string());
    assert!(AgentJob::of_run(&pool, &fix, &bad_run, "step-1")
        .await?
        .is_none());

    let no_id_run = CommandRun::new(CommandRunStatus::Pending);
    assert!(AgentJob::of_run(&pool, &fix, &no_id_run, "step-1")
        .await?
        .is_none());

    // wait_until_ended when claimDeadlineAt is already in the past -> immediately marks TimedOut!
    let expired_job_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "RunnerJob"
             ("_id", "version", "projectId", "stepId", "runsOnGlobalRunner", "status", "stepType",
              "origin", "script", "timeoutInMs", "claimDeadlineAt", "autoRemediationSuggestionId")
           VALUES ($1, 1, $2, 'step-1', FALSE, 'Pending', 'Bash', 'AiRemediation', 'echo 1', 5000, $3, $4)"#,
    )
    .bind(expired_job_id)
    .bind(project_id)
    .bind(Utc::now() - Duration::seconds(10))
    .bind(fix.id)
    .execute(&pool)
    .await?;

    let found_by_step = AgentJob::of_run(&pool, &fix, &no_id_run, "step-1").await?;
    assert_eq!(found_by_step.as_ref().map(|j| j.id), Some(expired_job_id));

    let bash_cmd = make_command(CommandStepType::Bash, Uuid::new_v4(), None, None)?;
    let timed_out = wait_until_ended(&pool, expired_job_id, &bash_cmd).await?;
    assert_eq!(timed_out.status, "TimedOut");

    // read_through_agent: bad tokenize + missing cluster -> Ok(None)
    assert!(read_through_agent(
        &pool,
        &fix,
        Uuid::new_v4(),
        "kubectl 'unterminated",
        "read-1"
    )
    .await?
    .is_none());
    assert!(
        read_through_agent(&pool, &fix, Uuid::new_v4(), "kubectl get pods", "read-1")
            .await?
            .is_none()
    );

    // hand_over error paths:
    // 1. Ssh refused immediately
    let mut conn = pool.acquire().await?;
    let mut ssh_cmd = bash_cmd.clone();
    ssh_cmd.step_type = CommandStepType::Ssh;
    assert!(matches!(
        hand_over(&mut conn, &fix, &ssh_cmd, "echo hi", "s1", Utc::now()).await,
        Err(HandOverError::Refused(_))
    ));

    // 2. Project enableAi = false -> Refused
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = false WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&mut *conn)
        .await?;
    assert!(matches!(
        hand_over(&mut conn, &fix, &bash_cmd, "echo hi", "s1", Utc::now()).await,
        Err(HandOverError::Refused(_))
    ));
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = true WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&mut *conn)
        .await?;

    // 3. Invalid agent UUID -> Refused
    let mut no_agent = bash_cmd.clone();
    no_agent.runner_id = "bad-uuid".to_string();
    assert!(matches!(
        hand_over(&mut conn, &fix, &no_agent, "echo hi", "s1", Utc::now()).await,
        Err(HandOverError::Refused(_))
    ));

    // 4. Missing Kubernetes cluster / agent -> Refused; missing Resource agent -> Refused; missing Runner -> Refused
    let k_cmd = make_command(
        CommandStepType::Kubectl,
        Uuid::new_v4(),
        Some(Uuid::new_v4()),
        None,
    )?;
    assert!(matches!(
        hand_over(
            &mut conn,
            &fix,
            &k_cmd,
            "kubectl get pods",
            "s2",
            Utc::now()
        )
        .await,
        Err(HandOverError::Refused(_))
    ));
    let r_cmd = make_command(
        CommandStepType::ResourceCommand,
        Uuid::new_v4(),
        None,
        Some(Uuid::new_v4()),
    )?;
    assert!(matches!(
        hand_over(
            &mut conn,
            &fix,
            &r_cmd,
            "docker restart web",
            "s3",
            Utc::now()
        )
        .await,
        Err(HandOverError::Refused(_))
    ));
    assert!(matches!(
        hand_over(&mut conn, &fix, &bash_cmd, "echo hi", "s4", Utc::now()).await,
        Err(HandOverError::Refused(_))
    ));

    // 5. Real Bash Runner hand_over succeeds, and hitting MAX_COMMANDS_PER_HOUR refuses!
    let runner_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key")
           VALUES ($1, 1, $2, 'R1', $3, 'k1')"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .bind(format!("r1-{suffix}"))
    .execute(&mut *conn)
    .await?;
    let ok_bash = make_command(CommandStepType::Bash, runner_id, None, None)?;
    let job_id = hand_over(&mut conn, &fix, &ok_bash, "echo ok", "s5", Utc::now())
        .await
        .map_err(|e| format!("hand_over bash: {e:?}"))?;
    assert!(AgentJob::read(&pool, job_id).await?.is_some());

    // Seed remaining jobs to reach MAX_COMMANDS_PER_HOUR and verify rate-limit refusal
    for i in 0..MAX_COMMANDS_PER_HOUR {
        sqlx::query(
            r#"INSERT INTO "RunnerJob"
                 ("_id", "version", "projectId", "stepId", "runsOnGlobalRunner", "status",
                  "stepType", "origin", "script", "timeoutInMs", "claimDeadlineAt")
               VALUES ($1, 1, $2, $3, FALSE, 'Succeeded', 'Bash', 'AiRemediation', 'echo 1', 1000, now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(format!("ai-command-{i}"))
        .execute(&mut *conn)
        .await?;
    }
    assert!(matches!(
        hand_over(&mut conn, &fix, &ok_bash, "echo rate", "s6", Utc::now()).await,
        Err(HandOverError::Refused(_))
    ));
    Ok(())
}

/// A project whose vCenter and cluster each have their AI agent, and a fix in it.
struct Agents {
    fix: Suggestion,
    vcenter: Uuid,
    vcenter_agent: Uuid,
    cluster: Uuid,
    cluster_agent: Uuid,
}

impl Agents {
    async fn new(pool: &sqlx::PgPool) -> Result<Self, sqlx::Error> {
        let fix = make_suggestion(Uuid::new_v4());
        let project = fix.project_id;
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
               VALUES ($1, 1, 'Acme', $2, true)"#,
        )
        .bind(project)
        .bind(project.to_string())
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion"
                 ("_id", "version", "projectId", "suggestionType", "status", "executionMode")
               VALUES ($1, 1, $2, 'CommandPlan', 'Approved', 'Suggest')"#,
        )
        .bind(fix.id)
        .bind(project)
        .execute(pool)
        .await?;
        let vcenter = Uuid::new_v4();
        let vcenter_agent = sqlx::query_scalar(
            r#"INSERT INTO "ResourceAiAgent" ("version", "projectId", "resourceType", "resourceId",
                 "resourceIdentifier", "connectionStatus", "lastAliveAt")
               VALUES (1, $1, 'VMwareVCenter', $2, 'vc-1', 'connected', now()) RETURNING "_id""#,
        )
        .bind(project)
        .bind(vcenter)
        .fetch_one(pool)
        .await?;
        let cluster = sqlx::query_scalar(
            r#"INSERT INTO "KubernetesCluster" ("version", "projectId", "name", "slug",
                 "clusterIdentifier", "aiRemediationMode")
               VALUES (1, $1, 'prod', 'prod', 'prod', 'RequireApproval') RETURNING "_id""#,
        )
        .bind(project)
        .fetch_one(pool)
        .await?;
        let cluster_agent = sqlx::query_scalar(
            r#"INSERT INTO "KubernetesAiAgent" ("version", "projectId", "kubernetesClusterId",
                 "connectionStatus", "lastAliveAt")
               VALUES (1, $1, $2, 'connected', now()) RETURNING "_id""#,
        )
        .bind(project)
        .bind(cluster)
        .fetch_one(pool)
        .await?;
        Ok(Self {
            fix,
            vcenter,
            vcenter_agent,
            cluster,
            cluster_agent,
        })
    }

    /// Hands `text` over for the change `command` of a plan, which was judged `tier`: what the
    /// agent is given.
    async fn given(
        &self,
        pool: &sqlx::PgPool,
        (command, tier): (&str, &str),
        text: &str,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        let mut step = json!({
            "sequence": 1,
            "runnerNameSnapshot": "agent",
            "command": command,
            "timeoutInMs": 5000,
            "policyVerdict": "RequiresApproval",
        });
        let place = if command.starts_with("kubectl ") {
            json!({
                "stepType": "Kubectl",
                "runnerId": self.cluster_agent,
                "kubernetesClusterId": self.cluster,
                "kubectlTier": tier,
            })
        } else {
            json!({
                "stepType": "ResourceCommand",
                "runnerId": self.vcenter_agent,
                "resourceType": "VMwareVCenter",
                "resourceId": self.vcenter,
                "resourceCommandTier": tier,
            })
        };
        if let (Some(step), Some(place)) = (step.as_object_mut(), place.as_object()) {
            step.extend(place.clone());
        }
        let plan = CommandPlan::parse(Some(&json!({ "commands": [step] }))).ok_or("no plan")?;
        let change = plan.commands.first().ok_or("no command")?;
        let mut connection = pool.acquire().await?;
        let job = hand_over(&mut connection, &self.fix, change, text, "s1", Utc::now())
            .await
            .map_err(|error| format!("{error:?}"))?;
        Ok(
            sqlx::query_scalar(r#"SELECT "payload" FROM "RunnerJob" WHERE "_id" = $1"#)
                .bind(job)
                .fetch_one(pool)
                .await?,
        )
    }
}

#[tokio::test]
async fn a_command_and_its_undo_go_to_the_agent_as_its_policy_reads_them() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let agents = Agents::new(&pool).await?;
    let start = "govc vm.power -on '/DC1/vm/Windows Server 2019'";
    let odd = "govc vm.power -on '/DC1/vm/web|01'";
    let stop = "govc vm.power -off -force '/DC1/vm/Prod VMs/web-01'";
    let patch = r#"kubectl patch deployment web -n web -p '{"spec": {"replicas": 2}}'"#;

    for (change, text, args, tier) in [
        // A name with a blank, and one with a character a shell would take for its own.
        (
            (start, "SafeWrite"),
            start,
            vec!["vm.power", "-on", "/DC1/vm/Windows Server 2019"],
            "SafeWrite",
        ),
        (
            (odd, "SafeWrite"),
            odd,
            vec!["vm.power", "-on", "/DC1/vm/web|01"],
            "SafeWrite",
        ),
        // An undo that changes more than its change, and one that changes less.
        (
            (start, "SafeWrite"),
            stop,
            vec!["vm.power", "-off", "-force", "/DC1/vm/Prod VMs/web-01"],
            "RiskyWrite",
        ),
        (
            (stop, "RiskyWrite"),
            start,
            vec!["vm.power", "-on", "/DC1/vm/Windows Server 2019"],
            "SafeWrite",
        ),
        (
            (patch, "RiskyWrite"),
            patch,
            vec![
                "patch",
                "deployment",
                "web",
                "-n",
                "web",
                "-p",
                r#"{"spec": {"replicas": 2}}"#,
            ],
            "RiskyWrite",
        ),
    ] {
        let payload = agents.given(&pool, change, text).await?;
        assert_eq!(payload["args"], json!(args), "{text}");
        assert_eq!(payload["tier"], tier, "{text}");
        // What the Dashboard shows of the command.
        assert_eq!(payload["displayCommand"], text);
        // The agent reads the words it was given once more, and has to come to the same.
        let words = std::iter::once(payload["program"].as_str().unwrap_or_default().to_string())
            .chain(args.iter().map(ToString::to_string))
            .collect::<Vec<_>>();
        let again = if text.starts_with("kubectl ") {
            ou_kubectl_policy::kubectl_policy::evaluate_args(&words[1..])
                .tier
                .as_str()
        } else {
            ou_resource_policy::evaluate_argv(
                ou_resource_policy::AiResourceType::VMwareVCenter,
                &words,
            )
            .tier
            .as_str()
        };
        assert_eq!(again, tier, "{text}");
    }

    // What the policy denies goes to nobody, whatever it was judged when it was planned.
    for (command, why) in [
        (
            "govc vm.destroy '/DC1/vm/web-01'",
            "Denied by the VMware vCenter command policy: ",
        ),
        (
            "kubectl get secrets -n web",
            "Denied by the kubectl command policy: ",
        ),
    ] {
        let refused = agents.given(&pool, (command, "SafeWrite"), command).await;
        assert!(
            refused.is_err_and(|error| error.to_string().contains(why)),
            "{command}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_shell_command_the_policy_refuses_goes_to_no_runner() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fix = Agents::new(&pool).await?.fix;
    let plan = CommandPlan::parse(Some(&json!({ "commands": [{
        "sequence": 1,
        "stepType": "Bash",
        "runnerId": Uuid::new_v4(),
        "runnerNameSnapshot": "web-1",
        "command": "systemctl restart nginx",
        "timeoutInMs": 5000,
        "policyVerdict": "RequiresApproval",
    }] })))
    .ok_or("no plan")?;
    let change = plan.commands.first().ok_or("no command")?;
    let mut connection = pool.acquire().await?;
    let undo = "rm -rf /srv/app";
    let refused = hand_over(&mut connection, &fix, change, undo, "s1", Utc::now()).await;
    let why = match refused {
        Err(HandOverError::Refused(why)) => why,
        other => return Err(format!("{other:?}").into()),
    };
    assert_eq!(
        why,
        "Denied by the remediation command policy: recursive or forced file deletion."
    );
    Ok(())
}

/// A fix of its own, an approved one and an undo all go to the agent through here.
#[tokio::test]
async fn a_change_and_its_undo_go_only_to_an_account_that_lists_what_they_change() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fix = Agents::new(&pool).await?.fix;
    let account: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudAccount" ("version", "projectId", "name", "provider", "accountId")
           VALUES (1, $1, 'prod', 'aws', '123456789012') RETURNING "_id""#,
    )
    .bind(fix.project_id)
    .fetch_one(&pool)
    .await?;
    let agent: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ResourceAiAgent" ("version", "projectId", "resourceType", "resourceId",
             "resourceIdentifier", "connectionStatus", "lastAliveAt")
           VALUES (1, $1, 'AwsAccount', $2, '123456789012', 'connected', now()) RETURNING "_id""#,
    )
    .bind(fix.project_id)
    .bind(account)
    .fetch_one(&pool)
    .await?;
    let service = "arn:aws:ecs:us-east-1:123456789012:service/prod/web";
    let scale_out = format!("cloud scale-out {service} --count 4");
    let undo = format!("cloud scale-in {service} --count 2");
    let plan = CommandPlan::parse(Some(&json!({ "commands": [{
        "sequence": 1,
        "stepType": "ResourceCommand",
        "runnerId": agent,
        "runnerNameSnapshot": "agent",
        "resourceType": "AwsAccount",
        "resourceId": account,
        "resourceCommandTier": "SafeWrite",
        "command": scale_out,
        "timeoutInMs": 5000,
        "policyVerdict": "RequiresApproval",
    }] })))
    .ok_or("no plan")?;
    let change = plan.commands.first().ok_or("no command")?;
    let mut connection = pool.acquire().await?;

    for text in [&scale_out, &undo] {
        let refused = hand_over(&mut connection, &fix, change, text, "s1", Utc::now()).await;
        let why = match refused {
            Err(HandOverError::Refused(why)) => why,
            other => return Err(format!("{text}: {other:?}").into()),
        };
        assert_eq!(why, format!("The resource {service} is not in this AWS account's inventory, so OneUptime AI may not change it. One created since the last listing is listed within 30 minutes."));
    }
    list_in_account(&pool, account, service, json!({})).await?;
    for text in [&scale_out, &undo] {
        hand_over(&mut connection, &fix, change, text, "s1", Utc::now())
            .await
            .map_err(|error| format!("{text}: {error:?}"))?;
    }
    drop(connection);
    let handed_over: Vec<String> =
        sqlx::query_scalar(r#"SELECT "script" FROM "RunnerJob" ORDER BY "createdAt""#)
            .fetch_all(&pool)
            .await?;
    assert_eq!(handed_over, [scale_out, undo]);
    Ok(())
}

/// The end of a command is seen while the sign of life of its run waits for the database
/// (#17591): here somebody else has the run's row.
#[tokio::test]
async fn a_command_ends_while_the_sign_of_life_of_its_run_waits() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" ("version", "name", "slug")
           VALUES (1, 'Signs of life', gen_random_uuid()::text) RETURNING "_id""#,
    )
    .fetch_one(&pool)
    .await?;
    let run: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" ("version", "projectId", "runType", "status")
           VALUES (1, $1, 'RemediationExecution', 'Running') RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    let job: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "RunnerJob"
             ("version", "projectId", "stepId", "status", "stepType", "origin", "script",
              "timeoutInMs", "claimDeadlineAt")
           VALUES (1, $1, 'step-1', 'Pending', 'Bash', 'AiRemediation', 'echo 1', 5000,
                   now() + interval '5 minutes')
           RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    let command = make_command(CommandStepType::Bash, Uuid::new_v4(), None, None)?;

    let mut held = pool.begin().await?;
    sqlx::query(r#"SELECT 1 FROM "AIRun" WHERE "_id" = $1 FOR UPDATE"#)
        .bind(run)
        .execute(&mut *held)
        .await?;
    let touch_every = std::time::Duration::from_millis(50);
    let waiting = wait_with_heartbeat(&pool, run, touch_every, job, &command);
    let ending = async {
        tokio::time::sleep(touch_every * 10).await;
        sqlx::query(r#"UPDATE "RunnerJob" SET "status" = 'Succeeded' WHERE "_id" = $1"#)
            .bind(job)
            .execute(&pool)
            .await
    };
    let both = async { tokio::join!(waiting, ending) };
    let (waited, ended) = tokio::time::timeout(std::time::Duration::from_secs(20), both).await?;
    ended?;
    assert_eq!(waited?.status, "Succeeded");
    held.rollback().await?;
    Ok(())
}
