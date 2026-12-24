//! Which changes a round that runs on its own leaves to a person, and what the model is told of
//! each: that OneUptime AI proposes it only while no other change ran.

use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use uuid::Uuid;

use super::super::test_round::{planned, Round, TestResult};
use super::*;

const RESTART: &str = "kubectl rollout restart deployment/web -n web";
const SET_IMAGE: &str = "kubectl set image deployment/web web=img:2 -n web";

fn cluster() -> Place {
    Place::cluster(Uuid::from_u128(2), Some("prod".to_string()))
}

/// How a cluster or resource that lists no command is set up, in the round `round`, which began
/// with it as `began_as`.
fn set_up(
    began_as: TargetRemediationMode,
    mode: TargetRemediationMode,
    round: u32,
) -> SetUp<'static> {
    SetUp {
        mode,
        began_as: Some(began_as),
        round,
        allowlist: &[],
    }
}

/// [`SET_IMAGE`] of a Deployment that Argo CD puts back.
fn put_back_change() -> PlanCommand {
    planned(
        SET_IMAGE,
        json!({ "gitOps": {
            "controller": "ArgoCD",
            "ownerKind": "Application",
            "ownerName": "shop",
            "objectKind": "deployment",
            "objectName": "web",
            "objectNamespace": "web",
            "putsBack": true,
            "reconcilesOnItsOwn": false,
            "summary": "Argo CD puts this change back at its next sync."
        } }),
    )
}

#[test]
fn each_change_of_a_cluster_says_what_holds_it_back() {
    use TargetRemediationMode::{Automatic, BypassApproval, RequireApproval};
    let coredns = "kubectl rollout restart deployment/coredns -n kube-system";
    let taint = "kubectl taint nodes worker-1 dedicated=db:NoSchedule";
    let patch = r#"kubectl patch node worker-1 -p '{"spec":{"unschedulable":true}}'"#;
    for (began_as, mode, round, command, expected) in [
        (Automatic, Automatic, 1, SET_IMAGE, "it is a riskier change, and cluster \"prod\" runs only safe changes on its own unless its kubectl allowlist names the exact command"),
        (BypassApproval, BypassApproval, 1, coredns, "it changes the protected namespace kube-system, where every change needs a human, in every mode"),
        (BypassApproval, BypassApproval, 1, "kubectl drain worker-1", "a node drain always needs a human, in every mode"),
        (BypassApproval, BypassApproval, 1, taint, "a node taint always needs a human, in every mode"),
        (BypassApproval, BypassApproval, 1, patch, "a patch of a Node always needs a human, in every mode"),
        (RequireApproval, RequireApproval, 1, RESTART, "cluster \"prod\" asks for approval of every change"),
        (Automatic, RequireApproval, 1, RESTART, "the AI remediation mode of cluster \"prod\" was changed to ask for approval during the round"),
        (BypassApproval, Automatic, 2, RESTART, "the AI remediation mode of cluster \"prod\" was changed to Automatic during the round, which asks for approval after a signal's first round"),
    ] {
        let set_up = set_up(began_as, mode, round);
        let needs = NeedsAPerson::for_kubectl(&cluster(), &set_up, command, true);
        assert_eq!(needs.reason, expected);
        assert!(needs.why.ends_with(" The command was NOT executed."), "{}", needs.why);
    }
}

#[test]
fn a_change_of_a_resource_and_one_through_a_runner_say_what_holds_them_back() {
    use TargetRemediationMode::{Automatic, BypassApproval};
    for (kind, mode, command, expected) in [
        (AiResourceType::DockerHost, Automatic, "docker stop web", "it is a riskier change, and Docker host \"prod\" runs only safe changes on its own unless its command allowlist names the exact command"),
        (AiResourceType::DockerSwarmCluster, BypassApproval, "docker node update --availability drain worker-1", "the command policy of Docker Swarm cluster \"prod\" says that this change always needs a human, in every mode"),
    ] {
        let place = Place::resource(kind.to_policy_type(), Uuid::from_u128(3), Some("prod".to_string()));
        let needs = NeedsAPerson::for_resource(&place, &set_up(mode, mode, 1), kind, command);
        assert_eq!(needs.reason, expected);
        assert!(needs.why.ends_with(" The command was NOT executed."), "{}", needs.why);
    }
    let needs = NeedsAPerson::for_shell("systemctl restart nginx", &[]);
    assert_eq!(
        needs.reason,
        "the rule's command allowlist does not let it run without a human"
    );
    assert!(
        needs.why.ends_with(" The command was NOT executed."),
        "{}",
        needs.why
    );
}

#[tokio::test]
async fn a_change_waits_for_approval_only_while_no_other_one_ran() -> TestResult {
    let mut round = or_skip!(Round::new(None).await?);
    round.set_up("Automatic", &[]).await?;
    let of_the_cluster = round.cluster.as_ref().map(|cluster| cluster.cluster_id);
    // A round of a rule, which no other follows, and the first of a cluster.
    for (cluster, once_another_ran) in [
        (None, LEFT_IN_THE_TEXT),
        (of_the_cluster, READ_BY_THE_NEXT_ROUND),
    ] {
        round.fix.kubernetes_cluster_id = cluster;
        let toolkit = round.toolkit();
        let before = round.change(&toolkit, SET_IMAGE, None).await;
        assert!(!before.success, "{before:?}");
        assert!(
            before.text.starts_with("Requires human approval: "),
            "{before:?}"
        );
        assert!(
            before.text.contains(PROPOSED_WHEN_NOTHING_RUNS),
            "{before:?}"
        );
        // The run's activity says why, not what the model does about it.
        let why = before.error_message.unwrap_or_default();
        assert!(why.ends_with("The command was NOT executed."), "{why}");

        let ran = round.change(&toolkit, RESTART, None).await;
        assert!(ran.success, "{ran:?}");
        assert!(ran.text.ends_with(NOT_PROPOSED_ANY_MORE), "{ran:?}");
        let after = round.change(&toolkit, SET_IMAGE, None).await;
        assert!(!after.success, "{after:?}");
        assert!(after.text.contains(once_another_ran), "{after:?}");
        assert!(
            !after.text.contains(PROPOSED_WHEN_NOTHING_RUNS),
            "{after:?}"
        );

        // Asked for twice, kept once: what the round's text lists.
        let held = toolkit.commands_needing_approval().await;
        let held: Vec<&str> = held
            .iter()
            .map(|held| held.command.command.as_str())
            .collect();
        assert_eq!(held, [SET_IMAGE]);
        let made = toolkit.executed_commands().await;
        let made: Vec<&str> = made.iter().map(|made| made.command.as_str()).collect();
        assert_eq!(made, [RESTART]);
    }
    Ok(())
}

#[tokio::test]
async fn a_change_that_no_agent_took_leaves_the_others_to_be_proposed() -> TestResult {
    let round = Round::with_agent(None, |script| {
        if script.starts_with("kubectl get ") {
            let deployment = r#"{"kind":"Deployment","metadata":{"name":"web","namespace":"web"}}"#;
            (true, deployment.to_string(), None)
        } else {
            // What printed something ran at least in part.
            (false, String::new(), None)
        }
    });
    let round = or_skip!(round.await?);
    round.set_up("Automatic", &[]).await?;
    let toolkit = round.toolkit();
    let never = "kubectl rollout restart deployment/fail-never -n web";
    let told = round.change(&toolkit, never, None).await;
    assert!(!told.success, "{told:?}");
    assert_eq!(round.made().await?, [never]);
    // It changed nothing, so the fix keeps no trace of it.
    assert!(toolkit.executed_commands().await.is_empty());
    let kept: Option<Value> = sqlx::query_scalar(
        r#"SELECT "commandPlan" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
    )
    .bind(round.fix.id)
    .fetch_one(&round.pool)
    .await?;
    assert_eq!(kept, None);
    let held = round.change(&toolkit, SET_IMAGE, None).await;
    assert!(held.text.contains(PROPOSED_WHEN_NOTHING_RUNS), "{held:?}");
    Ok(())
}

#[tokio::test]
async fn a_place_that_starts_to_ask_during_a_round_holds_the_next_change() -> TestResult {
    for (kind, place, change) in [
        (None, "cluster", RESTART),
        (
            Some(AiResourceType::DockerHost),
            "Docker host",
            "docker restart web",
        ),
    ] {
        let round = or_skip!(Round::new(kind).await?);
        let toolkit = round.toolkit();
        round.set_up("RequireApproval", &[]).await?;
        let told = round.change(&toolkit, change, None).await;
        let why = format!("The AI remediation mode of {place} \"prod\" was changed to ask for approval during this run, so no change runs on it unattended any more. The command was NOT executed.");
        assert_eq!(
            told.text,
            format!("{why} {PROPOSED_WHEN_NOTHING_RUNS} Do NOT try other changes on this {place}.")
        );
        assert_eq!(told.error_message, Some(why));
        assert_eq!(round.made().await?, Vec::<String>::new());
    }
    Ok(())
}

/// Whether another round works there, or how many ran there in the last hour, cannot be read.
#[tokio::test]
async fn a_guard_that_cannot_be_read_leaves_the_change_to_a_person() -> TestResult {
    let round = or_skip!(Round::new(None).await?);
    let limit = "The hourly limit on unattended AI fixes for cluster \"prod\" could not be checked, so the command was NOT executed.";
    let hold = "Whether another OneUptime AI round works on cluster \"prod\" could not be checked, so the command was NOT executed.";
    for (read_from, why, instead) in [
        ("suggestionType", limit, ""),
        (
            "verificationStatus",
            hold,
            " Do NOT try other changes on this cluster.",
        ),
    ] {
        let rename = |from: &str, to: &str| {
            let table = r#""AutoRemediationSuggestion""#;
            let rename = format!(r#"ALTER TABLE {table} RENAME COLUMN "{from}" TO "{to}""#);
            sqlx::query(AssertSqlSafe(rename)).execute(&round.pool)
        };
        rename(read_from, "gone").await?;
        let toolkit = round.toolkit();
        let told = round.change(&toolkit, RESTART, None).await;
        rename("gone", read_from).await?;
        assert_eq!(
            told.text,
            format!("{why} {PROPOSED_WHEN_NOTHING_RUNS}{instead}")
        );
        assert_eq!(toolkit.commands_needing_approval().await.len(), 1);
    }
    assert_eq!(round.made().await?, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn a_round_keeps_as_many_changes_for_a_person_as_a_plan_holds() -> TestResult {
    let round = or_skip!(Round::new(None).await?);
    let toolkit = round.toolkit();
    for number in 1..=MAX_PLAN_COMMANDS + 1 {
        let change = format!("kubectl set image deployment/web web=img:{number} -n web");
        let change = planned(&change, Value::Null);
        let told = toolkit.record_needing_approval(change, "it is a riskier change".to_string());
        let is_kept = number <= MAX_PLAN_COMMANDS;
        let expected = if is_kept {
            PROPOSED_WHEN_NOTHING_RUNS
        } else {
            NOT_KEPT
        };
        assert_eq!(told.await, expected);
    }
    let held = toolkit.commands_needing_approval().await;
    let held: Vec<i64> = held.iter().map(|held| held.command.sequence).collect();
    assert_eq!(held, [1, 2, 3, 4, 5]);
    Ok(())
}

/// Approved or not, Argo CD puts it back: the model says so, once.
#[tokio::test]
async fn a_change_that_is_put_back_says_so_whatever_holds_it_back() -> TestResult {
    let round = or_skip!(Round::new(None).await?);
    let summary = "Argo CD puts this change back at its next sync.";
    let change = put_back_change();
    let put_back = change.git_ops.as_ref().map(NeedsAPerson::put_back);
    let put_back = put_back.ok_or("a change of what Argo CD declares")?;
    assert_eq!(put_back.reason, "Argo CD Application \"shop\" declares deployment/web and puts this change back, so it only helps until the same change is made where deployment/web is declared");
    for needs in [NeedsAPerson::two_people(), put_back] {
        let told = round
            .toolkit()
            .leave_to_a_person(change.clone(), needs)
            .await;
        assert_eq!(told.text.matches(summary).count(), 1, "{}", told.text);
    }
    Ok(())
}
