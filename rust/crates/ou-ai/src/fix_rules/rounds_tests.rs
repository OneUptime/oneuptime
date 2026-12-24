//! What the feed says as a round starts: for each mode, on a cluster and on another resource, for
//! the first round and for the one after a fix that did not help.

use super::*;

/// When a round on `noun` that runs on its own asks after all.
fn becomes_a_proposal(noun: &str) -> String {
    format!("If the hourly circuit breaker for this {noun} trips, or another unattended OneUptime AI round already holds the {noun} (it is still changing it, or its fix is still being verified), this round becomes a proposal for your approval instead. Progress appears here.")
}

fn cluster(mode: TargetRemediationMode) -> Target<'static> {
    Target {
        kind: None,
        id: Uuid::nil(),
        name: "prod eu",
        mode,
    }
}

fn docker_host(mode: TargetRemediationMode) -> Target<'static> {
    Target {
        kind: Some(AiResourceType::DockerHost),
        name: "web 1",
        ..cluster(mode)
    }
}

#[test]
fn automatic_says_what_runs_on_its_own_and_what_asks() {
    let mode = TargetRemediationMode::Automatic;
    let proposal = becomes_a_proposal("cluster");
    assert_eq!(cluster(mode).announcement(1, None), format!("⚡ **OneUptime AI is fixing cluster \"prod eu\".** Automatic remediation is on for this cluster: AI is diagnosing with kubectl and will apply safe changes ({KUBECTL_SAFE_CHANGES}), plus riskier changes whose shape the cluster's kubectl allowlist names, on its own. A riskier change never runs on its own otherwise: if the round finds only riskier fixes, AI proposes exactly those for your one-click approval; if it also applied safe changes, a riskier fix is proposed only if verification shows the service did not recover. A {KUBECTL_ALWAYS_ASKS}, and destructive commands never run. {proposal}"));

    let proposal = becomes_a_proposal("Docker host");
    assert_eq!(docker_host(mode).announcement(1, None), format!("⚡ **OneUptime AI is fixing Docker host \"web 1\".** Automatic remediation is on for this Docker host: AI is diagnosing through its Docker AI agent and will apply safe changes ({RESOURCE_SAFE_CHANGES}), plus riskier changes whose shape the Docker host's command allowlist names, on its own. A riskier change never runs on its own otherwise: if the round finds only riskier fixes, AI proposes exactly those for your one-click approval; if it also applied safe changes, a riskier fix is proposed only if verification shows the service did not recover. A {RESOURCE_ALWAYS_ASKS}, and destructive commands never run. {proposal}"));
}

#[test]
fn bypass_approval_says_that_every_round_runs_on_its_own() {
    let mode = TargetRemediationMode::BypassApproval;
    let proposal = becomes_a_proposal("cluster");
    assert_eq!(cluster(mode).announcement(1, None), format!("⚡ **OneUptime AI is fixing cluster \"prod eu\".** Approvals are bypassed for this cluster: AI is diagnosing with kubectl and will apply whatever fix the policy allows — safe or riskier — on its own, without asking, except that a {KUBECTL_ALWAYS_ASKS}, so AI proposes such a change for your approval; destructive commands never run. {proposal}"));
    assert_eq!(cluster(mode).announcement(2, None), format!("⚡ **OneUptime AI is applying another kubectl fix on cluster \"prod eu\"** (round 2) — the previous fix did not recover the service. Approvals are bypassed for this cluster, so the new fix runs on its own: every kubectl change the policy allows, safe or riskier — except that a {KUBECTL_ALWAYS_ASKS}, so AI proposes such a change for your approval; destructive commands never run. {proposal}"));

    let proposal = becomes_a_proposal("Docker host");
    assert_eq!(docker_host(mode).announcement(1, None), format!("⚡ **OneUptime AI is fixing Docker host \"web 1\".** Approvals are bypassed for this Docker host: AI is diagnosing through its Docker AI agent and will apply whatever fix the command policy allows — safe or riskier — on its own, without asking, except that a {RESOURCE_ALWAYS_ASKS}, so AI proposes such a change for your approval; destructive commands never run. {proposal}"));
    assert_eq!(docker_host(mode).announcement(2, None), format!("⚡ **OneUptime AI is applying another fix on Docker host \"web 1\"** (round 2) — the previous fix did not recover the service. Approvals are bypassed for this Docker host, so the new fix runs on its own through its Docker AI agent: every change the command policy allows, safe or riskier — except that a {RESOURCE_ALWAYS_ASKS}, so AI proposes such a change for your approval; destructive commands never run. {proposal}"));
}

#[test]
fn a_round_whose_mode_asks_says_that_nothing_runs_before_the_approval() {
    let asks = TargetRemediationMode::RequireApproval;
    assert_eq!(cluster(asks).announcement(1, None), "⚡ **OneUptime AI is composing a kubectl fix for cluster \"prod eu\".** Nothing runs until you approve the plan — it will appear here shortly.");
    assert_eq!(docker_host(asks).announcement(1, None), "⚡ **OneUptime AI is composing a fix for Docker host \"web 1\".** Nothing runs until you approve the plan — it will appear here shortly.");
    // Automatic asks from the second round on.
    for mode in [asks, TargetRemediationMode::Automatic] {
        assert_eq!(cluster(mode).announcement(2, None), "⚡ **OneUptime AI is composing another kubectl fix for cluster \"prod eu\"** (round 2) — the previous fix did not recover the service. This round asks first: nothing runs until you approve the new plan, which will appear here shortly.");
        assert_eq!(docker_host(mode).announcement(2, None), "⚡ **OneUptime AI is composing another fix for Docker host \"web 1\"** (round 2) — the previous fix did not recover the service. This round asks first: nothing runs until you approve the new plan, which will appear here shortly.");
    }
}

#[test]
fn a_round_that_would_run_on_its_own_says_why_it_asks() {
    let bypass = TargetRemediationMode::BypassApproval;
    let why = Some("AI rule \"Ask us\" asks before fixing");
    assert_eq!(cluster(TargetRemediationMode::Automatic).announcement(1, why), "⚡ **OneUptime AI is composing a kubectl fix for cluster \"prod eu\"**. This round asks first because AI rule \"Ask us\" asks before fixing: nothing runs until you approve the plan, which will appear here shortly.");
    assert_eq!(docker_host(bypass).announcement(2, why), "⚡ **OneUptime AI is composing another fix for Docker host \"web 1\"** (round 2) — the previous fix did not recover the service. This round asks first because AI rule \"Ask us\" asks before fixing: nothing runs until you approve the plan, which will appear here shortly.");
}

#[test]
fn a_name_is_text_in_the_feed() {
    let odd = Target {
        name: "prod*eu*",
        ..cluster(TargetRemediationMode::RequireApproval)
    };
    let said = odd.announcement(1, None);
    assert!(said.contains(&escape_markdown_inline("prod*eu*")), "{said}");
    assert!(!said.contains("\"prod*eu*\""), "{said}");
}
