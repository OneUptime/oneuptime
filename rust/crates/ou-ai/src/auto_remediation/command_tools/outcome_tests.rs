//! What OneUptime AI hears of a command of its fix, and what the fix's activity says of it
//! (`RemediationCommandTools.test.ts`).

use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::*;
use crate::auto_remediation::command_plan::CommandPlan;
use crate::governance::TOOL_OUTPUT_PAGE_CHARS;

const RESTART: &str = "kubectl rollout restart deployment/web -n web";
const NOW: i64 = 1_700_000_000_000;

/// A command of a fix: `RESTART` on the cluster `prod`, with what `change` says otherwise.
fn command(change: Value) -> PlanCommand {
    let mut of = json!({
        "sequence": 1,
        "stepType": "Kubectl",
        "runnerId": Uuid::from_u128(1),
        "runnerNameSnapshot": "Kubernetes AI agent",
        "kubernetesClusterId": Uuid::from_u128(2),
        "kubernetesClusterNameSnapshot": "prod",
        "command": RESTART,
        "timeoutInMs": 30_000,
        "policyVerdict": "AutoApproved",
        "wasAutoExecuted": true
    });
    if let (Value::Object(of), Value::Object(change)) = (&mut of, change) {
        of.extend(change);
    }
    let plan = CommandPlan::parse(Some(&json!({ "commands": [of] })));
    let Some(command) = plan.and_then(|plan| plan.commands.into_iter().next()) else {
        unreachable!("it is a command of a plan");
    };
    command
}

fn on_docker() -> PlanCommand {
    command(json!({
        "stepType": "ResourceCommand",
        "resourceType": "DockerHost",
        "resourceId": Uuid::from_u128(3),
        "resourceNameSnapshot": "web-1",
        "command": "docker restart web"
    }))
}

fn on_a_runner() -> PlanCommand {
    command(json!({
        "stepType": "Bash",
        "runnerNameSnapshot": "db-1",
        "command": "systemctl restart nginx"
    }))
}

/// One that no agent took before the server gave up on it.
fn untaken() -> AgentJob {
    AgentJob {
        was_taken: false,
        ..AgentJob::ended("TimedOut", None, "", Some("Nobody took it."))
    }
}

#[test]
fn a_command_that_ran_is_evidence_however_it_ended() {
    let run = RunShared::default();
    let printed = "deployment.apps/web restarted";
    let failed = "[stderr]\nError from server (NotFound): deployments.apps \"web\" not found";
    for (command, job, ended, label) in [
        (
            command(json!({})),
            AgentJob::ended("Succeeded", Some(0), printed, None),
            "SUCCEEDED (exit code: 0).",
            "Executed on cluster \"prod\": kubectl rollout restart deployment/web -n web",
        ),
        (
            command(json!({})),
            AgentJob::ended("Failed", Some(1), failed, Some("Exit code 1")),
            "FAILED (exit code: 1, error: Exit code 1).",
            "Executed on cluster \"prod\": kubectl rollout restart deployment/web -n web",
        ),
        (
            on_docker(),
            AgentJob::ended("Succeeded", Some(0), "", None),
            "SUCCEEDED (exit code: 0).",
            "Executed on Docker host \"web-1\": docker restart web",
        ),
        (
            on_a_runner(),
            AgentJob::ended("Failed", Some(3), "", Some("Exit code 3")),
            "FAILED (exit code: 3, error: Exit code 3).",
            "Executed on Runner \"db-1\": systemctl restart nginx",
        ),
    ] {
        let told = Outcome::of(&run, &command).ended(&job);
        assert!(told.success && told.error_message.is_none(), "{told:?}");
        assert_eq!(told.row_count, usize::from(job.succeeded()));
        assert_eq!(told.citation_label.as_deref(), Some(label));
        assert!(told.text.contains(ended), "{}", told.text);
        let output = match job.output.as_deref() {
            Some("") | None => "(no output)",
            Some(output) => output,
        };
        assert!(told.text.contains(output), "{}", told.text);
        assert!(!told.text.contains("MAY have"), "{}", told.text);
    }
}

#[test]
fn a_command_its_agent_stopped_may_have_changed_something() {
    let run = RunShared::default();
    let killed = AgentJob::ended("Failed", None, "", Some("Killed (timeout 30000ms)"));
    let told = Outcome::of(&run, &command(json!({}))).ended(&killed);
    assert!(told.success && told.row_count == 0, "{told:?}");
    for part in [
        "FAILED (exit code: n/a, error: Killed (timeout 30000ms)).",
        "(its Kubernetes AI agent stopped it before it reported an exit code), so it MAY have changed the cluster.",
        "check with a read (run_kubectl) whether it took effect. Do NOT resend it blindly.",
    ] {
        assert!(told.text.contains(part), "{part}\n{}", told.text);
    }
}

#[test]
fn a_command_nobody_heard_of_again_may_have_run() {
    let run = RunShared::default();
    let lost = AgentJob::ended("TimedOut", None, "", Some("It stopped responding."));
    let plain = command(json!({}));
    let told = Outcome::of(&run, &plain).ended(&lost);
    // Neither a success nor a command that did not run: evidence of nothing but that.
    assert!(told.success && told.row_count == 0 && told.error_message.is_none());
    assert_eq!(
        told.citation_label.as_deref(),
        Some("Sent to cluster \"prod\", result unknown: kubectl rollout restart deployment/web -n web")
    );
    for part in [
        "RESULT UNKNOWN on cluster \"prod\": It stopped responding.",
        "The command reached its Kubernetes AI agent, so it MAY have run and changed the cluster.",
        "check with a read (run_kubectl) whether it took effect.",
    ] {
        assert!(told.text.contains(part), "{part}\n{}", told.text);
    }
    assert!(!told.text.contains("rollbackCommand"), "{}", told.text);
    // Its agent took it: it is asked again.
    assert!(Outcome::of(&run, &plain).not_now(NOW).is_none());

    let undone =
        command(json!({ "rollbackCommand": "kubectl rollout undo deployment/web -n web" }));
    let told = Outcome::of(&run, &undone).ended(&lost);
    assert!(
        told.text.contains("its rollbackCommand is not run blind"),
        "{}",
        told.text
    );
    // On a Runner's host there is no tool to read with.
    let told = Outcome::of(&run, &on_a_runner()).ended(&lost);
    assert!(
        told.text.contains("check whether it took effect"),
        "{}",
        told.text
    );
}

#[test]
fn an_agent_that_did_not_take_a_command_is_asked_nothing_more() {
    let run = RunShared::default();
    let restart = command(json!({}));
    let told = Outcome::of(&run, &restart).ended(&untaken());
    assert!(!told.success && told.citation_label.is_none(), "{told:?}");
    assert_eq!(
        told.error_message.as_deref(),
        Some("No command was run on cluster \"prod\": its Kubernetes AI agent did not pick up the command in time.")
    );
    for part in [
        "did NOT run on cluster \"prod\": Nobody took it. Nothing changed on the cluster.",
        "Do NOT send more commands to this cluster in this run",
    ] {
        assert!(told.text.contains(part), "{part}\n{}", told.text);
    }

    // The next one there is not handed over, and says why; one elsewhere is.
    let Some(next) = Outcome::of(&run, &restart).not_now(NOW) else {
        unreachable!("the agent left a command unanswered");
    };
    assert!(!next.success);
    assert!(
        next.text
            .contains("did not pick up an earlier command within 60s"),
        "{}",
        next.text
    );
    assert_eq!(
        next.error_message.as_deref(),
        Some("No command was run on cluster \"prod\": its Kubernetes AI agent did not pick up an earlier command, so it was unreachable for the rest of this run.")
    );
    assert!(Outcome::of(&run, &on_docker()).not_now(NOW).is_none());
}

#[test]
fn a_command_its_agent_refused_did_not_run() {
    let run = RunShared::default();
    let refused = AgentJob::ended(
        "Failed",
        None,
        "",
        Some("Refused by the agent: --token=made-up is not allowed"),
    );
    let docker = on_docker();
    let told = Outcome::of(&run, &docker).ended(&refused);
    assert!(!told.success && told.citation_label.is_none(), "{told:?}");
    assert!(
        told.text
            .contains("Refused by the agent: --token=made-up is not allowed."),
        "{}",
        told.text
    );
    // Everybody reads the activity who may read the incident: it says only that it was refused.
    assert_eq!(
        told.error_message.as_deref(),
        Some("No command was run on Docker host \"web-1\": it was refused, or its Docker AI agent did not run it.")
    );
    // The agent is there.
    assert!(Outcome::of(&run, &docker).not_now(NOW).is_none());
}

/// Nobody would see to what a change did that ends after the run: its whole time has to fit.
#[test]
fn a_change_that_no_longer_fits_into_the_runs_time_is_not_sent() {
    let run = RunShared::default();
    let restart = command(json!({}));
    let needed = CommandTime::whole(30_000).longest_ms();
    run.ends_at(NOW + needed);
    assert!(Outcome::of(&run, &restart).not_now(NOW).is_none());
    let Some(told) = Outcome::of(&run, &restart).not_now(NOW + 1_000) else {
        unreachable!("a second is missing");
    };
    assert!(!told.success);
    let said = told.error_message.unwrap_or_default();
    assert_eq!(
        said,
        "Not enough time is left before this run's time limit to run this command (about 95s remain; it may need 96s including the wait for the Kubernetes AI agent). Nothing was run."
    );
    assert!(told.text.starts_with(&said), "{}", told.text);
}

#[test]
fn a_long_output_of_a_change_is_read_on_in() {
    let run = RunShared::default();
    let printed = format!(
        "{}\npassword=made-up-secret\nTHE-END",
        "pod restarted\n".repeat(TOOL_OUTPUT_PAGE_CHARS / 10)
    );
    let job = AgentJob::ended("Succeeded", Some(0), &printed, None);
    let told = Outcome::of(&run, &command(json!({}))).ended(&job);
    assert!(
        told.text.contains("outputId=\"out-1\"") && !told.text.contains("THE-END"),
        "{}",
        told.text
    );
    let mut asked = Map::new();
    asked.insert("outputId".to_string(), json!("out-1"));
    asked.insert("offset".to_string(), json!(-60));
    let end = run.read_output(&asked);
    assert!(end.text.contains("THE-END"), "{}", end.text);
    // What it printed is redacted before the model reads it, on every page.
    assert!(!end.text.contains("made-up-secret"), "{}", end.text);
}

#[test]
fn a_long_command_is_cited_by_its_start() {
    let run = RunShared::default();
    let long = command(json!({
        "command": format!("kubectl  scale deployment/web -n web --replicas=3 {}", "--v=1 ".repeat(20))
    }));
    let told = Outcome::of(&run, &long).ended(&AgentJob::ended("Succeeded", Some(0), "", None));
    let label = told.citation_label.unwrap_or_default();
    let cited = label
        .strip_prefix("Executed on cluster \"prod\": ")
        .unwrap_or_default();
    assert!(
        cited.starts_with("kubectl scale deployment/web -n web --replicas=3 --v=1"),
        "{label}"
    );
    assert!(
        cited.ends_with('\u{2026}') && js::length(cited) == 81,
        "{label}"
    );
}
