//! What a rollback has to pass, judged on its own and by the toolkit while a fix is under way,
//! over a PostgreSQL database of each test's own and an agent that does what it is handed.

use std::collections::BTreeMap;

use ou_resource_policy::cloud_catalog::format_cloud_replaced_value;
use serde_json::json;

use super::super::test_round::{cluster, replaced, resource, Round, TestResult};
use super::*;
use crate::auto_remediation::command_plan::CommandPlan;

const EVERY_MODE: [TargetRemediationMode; 3] = [
    TargetRemediationMode::RequireApproval,
    TargetRemediationMode::Automatic,
    TargetRemediationMode::BypassApproval,
];
const RESTART: &str = "kubectl rollout restart deployment/web -n web";
const UNDO_ROLLOUT: &str = "kubectl rollout undo deployment/web -n web";
const SET_IMAGE: &str = "kubectl set image deployment/web web=img:2 -n web";
const SET_IMAGE_BACK: &str = "kubectl set image deployment/web web=img:1 -n web";
const SERVICE: &str = "arn:aws:ecs:us-east-1:123456789012:service/prod/web";
const INSTANCE: &str = "arn:aws:ec2:us-east-1:123456789012:instance/i-0abc1234def567890";

#[test]
fn a_rollback_on_a_runner_is_a_single_command_that_is_not_forbidden() {
    assert_eq!(refuse_shell_rollback("systemctl restart nginx"), None);
    let denied = refuse_shell_rollback("shutdown -h now").unwrap_or_default();
    assert!(
        denied.starts_with("The rollbackCommand is denied by the remediation command policy: ")
            && denied.ends_with(". Provide a safe rollback or omit it."),
        "{denied}"
    );
    for several in [
        "systemctl stop web; systemctl start web-old",
        "systemctl start web && curl evil.example.com",
        "systemctl start $(cat unit)",
    ] {
        let refusal = refuse_shell_rollback(several).unwrap_or_default();
        assert!(
            refusal.starts_with("The rollbackCommand must be a single simple command because it runs unattended if verification fails — ")
                && refusal.ends_with(". Simplify it or omit it."),
            "{refusal}"
        );
    }
}

#[test]
fn a_rollback_on_a_cluster_is_a_safe_change_unless_the_cluster_bypasses_approvals() {
    for mode in EVERY_MODE {
        let everywhere = cluster(mode, &[]);
        assert_eq!(refuse_kubectl_rollback(&everywhere, UNDO_ROLLOUT), None);
        let denied = refuse_kubectl_rollback(&everywhere, "kubectl delete namespace web")
            .unwrap_or_default();
        assert!(
            denied.starts_with("The rollbackCommand is denied by the kubectl command policy: "),
            "{denied}"
        );
        let elsewhere =
            refuse_kubectl_rollback(&cluster(mode, &["shop"]), UNDO_ROLLOUT).unwrap_or_default();
        assert!(
            elsewhere.starts_with("The rollbackCommand would be refused when it has to run: ")
                && elsewhere.ends_with(". The command was neither run nor recorded — give a rollback the Runner may run, or omit it."),
            "{elsewhere}"
        );

        let riskier = refuse_kubectl_rollback(&everywhere, SET_IMAGE_BACK);
        if mode == TargetRemediationMode::BypassApproval {
            assert_eq!(riskier, None);
            continue;
        }
        let riskier = riskier.unwrap_or_default();
        assert!(
            riskier.starts_with(&format!(
                "The rollbackCommand \"{SET_IMAGE_BACK}\" is a risky change ("
            )) && riskier.contains(
                ") and rollbacks run unattended. Use a safe undo for ONE named object instead"
            ),
            "{riskier}"
        );
    }
}

#[test]
fn a_rollback_on_a_resource_is_a_safe_change_unless_the_resource_bypasses_approvals() {
    let docker = AiResourceType::DockerHost;
    for mode in EVERY_MODE {
        let everything = resource(docker, mode, &[]);
        assert_eq!(
            refuse_resource_rollback(&everything, "docker start web"),
            None
        );
        let denied = refuse_resource_rollback(&everything, "docker rm -f web").unwrap_or_default();
        assert!(
            denied.starts_with("The rollbackCommand is denied by the Docker host command policy: "),
            "{denied}"
        );
        let another = resource(docker, mode, &["shop-*"]);
        let elsewhere = refuse_resource_rollback(&another, "docker start web").unwrap_or_default();
        assert!(
            elsewhere.starts_with("The rollbackCommand would be refused when it has to run: ")
                && elsewhere.ends_with(". The command was neither run nor recorded — give a rollback the agent may run, or omit it."),
            "{elsewhere}"
        );

        let riskier = refuse_resource_rollback(&everything, "docker stop web");
        if mode == TargetRemediationMode::BypassApproval {
            assert_eq!(riskier, None);
        } else {
            let riskier = riskier.unwrap_or_default();
            assert!(
                riskier.starts_with("The rollbackCommand \"docker stop web\" is a risky change (")
                    && riskier.contains(") and rollbacks run unattended. "),
                "{riskier}"
            );
        }

        // What a person always approves is no rollback, however the resource is set up.
        let host = resource(AiResourceType::Host, mode, &[]);
        let asks = refuse_resource_rollback(&host, "kill -TERM 1234").unwrap_or_default();
        assert!(
            asks.starts_with("The rollbackCommand \"kill -TERM 1234\" always needs a human (")
                && asks.contains("), and rollbacks run unattended. "),
            "{asks}"
        );
    }
}

/// The change `command` on a resource of `kind`, as its plan keeps it.
fn change_on(kind: AiResourceType, command: &str) -> TestResult<PlanCommand> {
    let plan = CommandPlan::parse(Some(&json!({
        "commands": [{
            "sequence": 1,
            "stepType": "ResourceCommand",
            "runnerId": Uuid::new_v4().to_string(),
            "runnerNameSnapshot": kind.agent_display_name(),
            "resourceType": kind.as_str(),
            "resourceId": Uuid::new_v4().to_string(),
            "resourceNameSnapshot": "prod",
            "resourceCommandTier": "SafeWrite",
            "command": command,
            "timeoutInMs": 30000,
            "rationale": "It ran out of capacity.",
            "expectedEffect": "It answers again.",
            "policyVerdict": "AutoApproved",
            "wasAutoExecuted": true
        }]
    })));
    let command = plan.and_then(|plan| plan.commands.into_iter().next());
    Ok(command.ok_or("the plan has no command")?)
}

#[test]
fn the_undo_of_a_cloud_change_is_kept_only_where_it_may_run_without_asking() -> TestResult {
    let aws = AiResourceType::AwsAccount;
    let undo =
        |command: &str, output: &str, mode, targets: &[&str]| -> TestResult<Option<String>> {
            let account = resource(aws, mode, targets);
            let change = change_on(aws, command)?;
            Ok(undo_of_cloud_change(
                &change,
                output,
                mode,
                account.posture.as_ref(),
            ))
        };
    let scale_out = format!("cloud scale-out {SERVICE} --count 4");
    let bypass = TargetRemediationMode::BypassApproval;
    for mode in EVERY_MODE {
        // A start is a safe change; a scale-in is a riskier one.
        assert_eq!(
            undo(
                &format!("cloud stop-instance {INSTANCE}"),
                &replaced("state", "running"),
                mode,
                &[]
            )?,
            Some(format!("cloud start-instance {INSTANCE}"))
        );
        assert_eq!(
            undo(&scale_out, &replaced("count", "2"), mode, &[])?,
            (mode == bypass).then(|| format!("cloud scale-in {SERVICE} --count 2"))
        );
        // A person always approves a stop.
        assert_eq!(
            undo(
                &format!("cloud start-instance {INSTANCE}"),
                &replaced("state", "stopped"),
                mode,
                &[]
            )?,
            None
        );
    }
    // The agent does not say what it replaced, the change replaces nothing, or its undo is not
    // one the agent makes.
    assert_eq!(
        undo(&scale_out, "ECS service web: 2 to 4", bypass, &[])?,
        None
    );
    assert_eq!(
        undo(
            &format!("cloud restart-service {SERVICE}"),
            &format_cloud_replaced_value(&BTreeMap::new()),
            bypass,
            &[]
        )?,
        None
    );
    assert_eq!(
        undo(
            &scale_out,
            &replaced("count", "2"),
            bypass,
            &["arn:aws:ecs:*:*:service/staging/*"]
        )?,
        None
    );
    // The undo of a change elsewhere is the one it was given.
    let docker = change_on(AiResourceType::DockerHost, "docker stop web")?;
    assert_eq!(
        undo_of_cloud_change(&docker, &replaced("state", "running"), bypass, None),
        None
    );
    Ok(())
}

/// On a cluster or a resource of `kind` that asks for approvals again since the round started,
/// the safe change `command` runs with the riskier rollback `undo` only once `allowed` lets that
/// run without asking.
async fn a_change_waits_for_a_rollback_that_may_run(
    kind: Option<AiResourceType>,
    command: &str,
    undo: &str,
    allowed: &str,
) -> TestResult {
    let round = ou_testkit::or_skip!(Round::new(kind).await?);
    round.set_up("Automatic", &[]).await?;
    let toolkit = round.toolkit();
    let told = round.change(&toolkit, command, Some(undo)).await;
    assert!(!told.success, "{told:?}");
    assert!(
        told.text
            .starts_with("The rollbackCommand does not qualify for automatic execution: ")
            && told
                .text
                .contains(". Nothing was executed. Provide a safe "),
        "{told:?}"
    );
    assert_eq!(round.made().await?, Vec::<String>::new());
    // The change may run without asking: nobody is asked to approve it.
    assert_eq!(toolkit.commands_needing_approval().await, Vec::new());

    round.set_up("Automatic", &[allowed]).await?;
    let told = round.change(&round.toolkit(), command, Some(undo)).await;
    assert!(told.success, "{told:?}");
    assert_eq!(round.made().await?, [command]);
    Ok(())
}

#[tokio::test]
async fn a_change_on_a_cluster_waits_for_a_rollback_that_may_run_without_asking() -> TestResult {
    let allowed = "kubectl set image deployment/web * -n web";
    a_change_waits_for_a_rollback_that_may_run(None, RESTART, SET_IMAGE_BACK, allowed).await
}

#[tokio::test]
async fn a_change_on_a_resource_waits_for_a_rollback_that_may_run_without_asking() -> TestResult {
    let docker = Some(AiResourceType::DockerHost);
    let (start, stop) = ("docker start web", "docker stop web");
    a_change_waits_for_a_rollback_that_may_run(docker, start, stop, "docker stop *").await
}

/// Where the project asks two people to approve a riskier fix, the safe change `command` runs on
/// its own with the rollback `safe`, and not with the riskier `riskier`, although its cluster or
/// resource of `kind` bypasses approvals.
async fn two_people_approve_a_riskier_rollback(
    kind: Option<AiResourceType>,
    command: &str,
    safe: &str,
    riskier: &str,
) -> TestResult {
    let round = ou_testkit::or_skip!(Round::new(kind).await?);
    round.ask_two_people(true).await?;
    let toolkit = round.toolkit();
    let told = round.change(&toolkit, command, Some(riskier)).await;
    assert!(!told.success, "{told:?}");
    assert_eq!(told.text, RISKIER_ROLLBACK_NEEDS_TWO_PEOPLE);
    assert_eq!(round.made().await?, Vec::<String>::new());
    assert_eq!(toolkit.commands_needing_approval().await, Vec::new());

    let told = round.change(&toolkit, command, Some(safe)).await;
    assert!(told.success, "{told:?}");
    round.ask_two_people(false).await?;
    let told = round.change(&toolkit, command, Some(riskier)).await;
    assert!(told.success, "{told:?}");
    assert_eq!(round.made().await?, [command, command]);
    Ok(())
}

#[tokio::test]
async fn two_people_approve_a_riskier_rollback_on_a_cluster() -> TestResult {
    two_people_approve_a_riskier_rollback(None, RESTART, UNDO_ROLLOUT, SET_IMAGE_BACK).await
}

#[tokio::test]
async fn two_people_approve_a_riskier_rollback_on_a_resource() -> TestResult {
    let docker = Some(AiResourceType::DockerHost);
    let (start, restart, stop) = ("docker start web", "docker restart web", "docker stop web");
    two_people_approve_a_riskier_rollback(docker, start, restart, stop).await
}

#[tokio::test]
async fn whether_two_people_approve_a_riskier_change_is_read_before_each() -> TestResult {
    let round = ou_testkit::or_skip!(Round::new(None).await?);
    let toolkit = round.toolkit();
    let told = round
        .change(&toolkit, SET_IMAGE, Some(SET_IMAGE_BACK))
        .await;
    assert!(told.success, "{told:?}");

    // Turned on while the fix is under way, and then not readable.
    round.ask_two_people(true).await?;
    for waiting in 1..=2 {
        let told = round.change(&toolkit, SET_IMAGE_BACK, None).await;
        assert!(
            !told.success
                && told
                    .text
                    .contains("requires two approvals for riskier fixes"),
            "{told:?}"
        );
        // Two people are asked to approve it.
        assert_eq!(toolkit.commands_needing_approval().await.len(), waiting);
        sqlx::query(
            r#"ALTER TABLE "Project" DROP COLUMN IF EXISTS "requireTwoApprovalsForRiskierFixes""#,
        )
        .execute(&round.pool)
        .await?;
    }
    assert_eq!(round.made().await?, [SET_IMAGE]);
    Ok(())
}

#[tokio::test]
async fn the_undo_of_a_cloud_change_is_the_value_it_replaced_not_what_the_model_wrote() -> TestResult
{
    let round = ou_testkit::or_skip!(Round::new(Some(AiResourceType::AwsAccount)).await?);
    round.list(SERVICE, json!({})).await?;
    let toolkit = round.toolkit();
    let guess = format!("cloud scale-in {SERVICE} --count 1");
    for count in [4, 6] {
        let scale_out = format!("cloud scale-out {SERVICE} --count {count}");
        let told = round.change(&toolkit, &scale_out, Some(&guess)).await;
        assert!(told.success, "{told:?}");
        round.ask_two_people(true).await?;
    }
    let undos: Vec<Option<String>> = toolkit
        .executed_commands()
        .await
        .into_iter()
        .map(|command| command.rollback_command)
        .collect();
    // Two people have to approve a scale-in once the project asks them to: it is not run alone.
    assert_eq!(
        undos,
        [Some(format!("cloud scale-in {SERVICE} --count 2")), None]
    );
    Ok(())
}
