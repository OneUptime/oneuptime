//! What the feed says of a plan that waits for approval, and of a fix that ran.

use serde_json::{json, Value};

use super::*;
use crate::auto_remediation::command_tools::test_round::planned;

const UNDO: &str = "kubectl rollout undo deployment/api -n shop";
const SCALE: &str = "kubectl scale deployment/api --replicas=6 -n shop";

/// [`UNDO`], which OneUptime wrote for a recorded change.
fn recorded_undo() -> PlanCommand {
    let change = "6c2f8d30-0000-4000-8000-0000000000a1";
    planned(UNDO, json!({ "rolledBackChangeId": change }))
}

/// [`SCALE`] of a Deployment that Argo CD declares, and puts back or not.
fn declared_scale(puts_back: bool) -> PlanCommand {
    planned(
        SCALE,
        json!({ "gitOps": {
            "controller": "ArgoCD",
            "ownerKind": "Application",
            "ownerName": "shop",
            "objectKind": "deployment",
            "objectName": "api",
            "objectNamespace": "shop",
            "putsBack": puts_back,
            "reconcilesOnItsOwn": puts_back,
            "summary": "Argo CD declares it."
        } }),
    )
}

/// A change of an OpenStack cloud that touches `instances` of `projects`.
fn reaches(kind: &str, instances: usize, projects: &[&str]) -> PlanCommand {
    let projects: Vec<Value> = projects.iter().map(|id| json!({ "id": id })).collect();
    let reach = json!({
        "route": "server evacuate",
        "kind": kind,
        "instanceCount": instances,
        "projectCount": projects.len(),
        "projects": projects,
        "isComplete": true
    });
    planned(SCALE, json!({ "reach": reach }))
}

fn plan(commands: &[PlanCommand]) -> CommandPlan {
    CommandPlan {
        commands: commands.to_vec(),
        execution_status: None,
        execution_started_at: None,
        execution_completed_at: None,
        rollback_status: None,
        rollback_heartbeat_at: None,
        telemetry_verification_baseline: None,
    }
}

/// What the feed says of the plan of `commands` that OneUptime AI proposes on a cluster.
fn proposed(commands: &[PlanCommand]) -> String {
    let round = Proposer::AskingRound("cluster \"prod\"");
    describe_proposed_plan_for_feed("OneUptime AI", round, &plan(commands))
}

/// The same of any plan of `count` commands, with `said` of it.
fn proposal(count: usize, said: &str) -> String {
    format!("⚡ **OneUptime AI proposes a command fix on cluster \"prod\"** ({count} command(s)).{said} Review it on the Remediation card: nothing runs until someone approves it.")
}

#[test]
fn a_plan_says_that_it_starts_by_rolling_a_recorded_change_back() {
    let scale = planned(SCALE, Value::Null);
    assert_eq!(
        proposed(&[recorded_undo(), scale.clone()]),
        proposal(
            2,
            &format!(" It starts by rolling back a recorded change: `{UNDO}`.")
        )
    );
    assert_eq!(
        proposed(&[recorded_undo()]),
        proposal(1, &format!(" It rolls back a recorded change: `{UNDO}`."))
    );
    // It does not start with one here, and the model wrote the undo there.
    assert_eq!(proposed(&[scale.clone(), recorded_undo()]), proposal(2, ""));
    assert_eq!(
        proposed(&[planned(UNDO, Value::Null), scale]),
        proposal(2, "")
    );
}

#[test]
fn a_plan_says_who_puts_its_change_back_and_where_it_lasts() {
    let lasts = "so it only helps for now: the lasting fix is the same change where deployment/api is declared.";
    let owner = "Argo CD Application \"shop\" declares deployment/api";
    assert_eq!(
        proposed(&[declared_scale(true)]),
        proposal(1, &format!(" {owner} and puts this change back, {lasts}"))
    );
    assert_eq!(
        proposed(&[recorded_undo(), declared_scale(true)]),
        proposal(2, &format!(" It starts by rolling back a recorded change: `{UNDO}`. {owner} and puts a change in this plan back, {lasts}"))
    );
    assert_eq!(proposed(&[declared_scale(false)]), proposal(1, ""));
}

#[test]
fn a_plan_of_a_workflow_is_told_as_its_own() {
    let told = |name: Option<&str>| {
        let plan = plan(&[reaches("changes", 1, &["p1"])]);
        describe_proposed_plan_for_feed("OneUptime AI", Proposer::Workflow(name), &plan)
    };
    let said = "proposes a fix.** It changes 1 instance in 1 project. Review the exact command and why, then approve with one click to run it.";
    assert_eq!(
        told(Some("Move off a dead host")),
        format!("⚡ **Move off a dead host {said}")
    );
    assert_eq!(told(None), format!("⚡ **Workflow {said}"));
}

#[test]
fn a_plan_of_what_a_round_did_not_run_on_its_own_says_so() {
    let told = |commands: &[PlanCommand]| {
        let round = Proposer::UnattendedRound("cluster \"prod\"");
        describe_proposed_plan_for_feed("OneUptime AI", round, &plan(commands))
    };
    let left = |changes: &str, said: &str| {
        format!("⚡ **OneUptime AI needs your approval for {changes} on cluster \"prod\" that it did not run on its own.**{said} The Remediation card says why: nothing runs until someone approves it.")
    };
    let scale = planned(SCALE, Value::Null);
    assert_eq!(told(std::slice::from_ref(&scale)), left("1 change", ""));
    assert_eq!(
        told(&[recorded_undo(), scale]),
        left(
            "2 changes",
            &format!(" It starts by rolling back a recorded change: `{UNDO}`.")
        )
    );
}

#[test]
fn a_plan_says_how_much_of_an_openstack_cloud_it_touches() {
    let one = reaches("changes", 1, &["p1"]);
    let more = reaches("changes", 3, &["p1", "p2"]);
    assert_eq!(
        describe_openstack_reach(std::slice::from_ref(&one)),
        " It changes 1 instance in 1 project."
    );
    assert_eq!(
        describe_openstack_reach(&[one, more]),
        " It changes 4 instances in 2 projects."
    );
    // What it is on is not what it changes.
    assert_eq!(
        describe_openstack_reach(&[reaches("on-host", 3, &["p1"])]),
        ""
    );
}

#[test]
fn a_fix_that_ran_says_what_it_left_to_a_person() {
    let restart = [planned(
        "kubectl rollout restart deployment/api -n shop",
        Value::Null,
    )];
    let told = |commands: &[PlanCommand], has_failed: bool, held: usize| {
        let place = "cluster \"prod\"";
        describe_fix_that_ran_for_feed("OneUptime AI", place, commands, has_failed, held)
    };
    let ran = |said: &str| {
        format!("⚡ **OneUptime AI ran a fix on cluster \"prod\" without asking** (1 command(s)).{said} Verification is watching for recovery.")
    };
    let note = told(&restart, false, 0);
    assert_eq!(note.markdown, ran(""));
    assert_eq!(note.color, GREEN_500);
    assert!(note.posts_to_channels);
    let left = " 1 more change needs a person, and nobody is asked to approve it: the Remediation card says why.";
    assert_eq!(told(&restart, false, 1).markdown, ran(left));
    let undone = format!(" It rolls back a recorded change: `{UNDO}`.");
    assert_eq!(told(&[recorded_undo()], false, 0).markdown, ran(&undone));

    let failed = told(&restart, true, 2);
    assert_eq!(failed.markdown, "⚠️ **OneUptime AI's command fix on cluster \"prod\" did not fully succeed** (1 command(s)). 2 more changes need a person, and nobody is asked to approve them: the Remediation card says why. Review the executed commands on the Remediation card.");
    assert_eq!(failed.color, RED_500);
}
