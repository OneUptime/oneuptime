//! What each round is told to do. A person finds the same sections in the text of every round,
//! and the round after it goes on from them.

use ou_resource_policy::{evaluate_command, ResourceCommandTier};

use super::*;
use crate::auto_remediation::command_tools::test_round::{cluster, resource};

const RUNS_ON_ITS_OWN: [TargetRemediationMode; 2] = [
    TargetRemediationMode::Automatic,
    TargetRemediationMode::BypassApproval,
];

/// The instructions of a round in `mode` of a rule, and on a cluster and on every kind of
/// resource, set up each way that lets a round run on its own.
fn every_round(mode: ToolkitMode) -> Vec<Instructions> {
    let mut rounds = vec![for_rule(mode)];
    for set_up in RUNS_ON_ITS_OWN {
        rounds.push(for_cluster(&cluster(set_up, &[]), mode, true));
        let resources = AiResourceType::ALL.map(|kind| resource(kind, set_up, &[]));
        rounds.extend(resources.iter().map(|place| for_resource(place, mode)));
    }
    rounds
}

/// The sections that `persona` asks the text of its round to have, in their order.
fn sections(persona: &str) -> Vec<&str> {
    let asked = persona.split_once("with exactly these markdown sections:\n");
    let (_, asked) = asked.unwrap_or_default();
    asked
        .lines()
        .filter_map(|line| line.strip_prefix("**")?.split("**").next())
        .collect()
}

#[test]
fn the_text_of_every_round_has_the_sections_of_a_fix_or_of_a_plan() {
    for round in every_round(ToolkitMode::FullAuto) {
        let expected = [
            "Summary",
            "Diagnosis",
            "Actions taken",
            "Verification",
            "Recommendations",
        ];
        assert_eq!(sections(&round.persona), expected, "{}", round.question);
        assert!(round.persona.contains("execute_remediation_command"));
    }
    for round in every_round(ToolkitMode::Suggest) {
        let expected = [
            "Summary",
            "Diagnosis",
            "Proposed remediation",
            "Risks",
            "Verification",
        ];
        assert_eq!(sections(&round.persona), expected, "{}", round.question);
        assert!(round.persona.contains("propose_remediation_commands"));
        assert!(!round.persona.contains("execute_remediation_command"));
    }
}

#[test]
fn a_change_kept_back_beside_another_never_waits_for_approval() {
    for round in every_round(ToolkitMode::FullAuto) {
        // The exact change is still asked for: it is what the next round, or a person, goes on with.
        assert!(round
            .persona
            .contains("with execute_remediation_command anyway"));
        assert!(
            round.persona.contains("nobody is asked to approve that one in this round: it stays in the round's text and in your recommendations, so never write that it waits for approval"),
            "{}",
            round.persona
        );
    }
}

#[test]
fn a_round_is_asked_for_what_its_mode_lets_it_do() {
    let on_its_own = "a riskier fix never runs without a human's approval";
    let bypassed = "its operator bypassed approvals";
    for (set_up, promise) in RUNS_ON_ITS_OWN.into_iter().zip([on_its_own, bypassed]) {
        let cluster = cluster(set_up, &[]);
        let host = resource(AiResourceType::Host, set_up, &[]);
        let fixes = [
            for_cluster(&cluster, ToolkitMode::FullAuto, true),
            for_resource(&host, ToolkitMode::FullAuto),
        ];
        for (fix, place) in fixes.iter().zip(["Kubernetes cluster", "host"]) {
            let begins = format!("A signal has been declared on {place} \"prod\" and ");
            assert!(fix.question.starts_with(&begins), "{}", fix.question);
            assert!(fix.question.contains(promise), "{}", fix.question);
            assert!(fix.question.ends_with(" and remediate now."));
            let is_bypassed = set_up == TargetRemediationMode::BypassApproval;
            assert_eq!(fix.persona.contains(BYPASS_MODE), is_bypassed);
        }
        let plans = [
            for_cluster(&cluster, ToolkitMode::Suggest, true),
            for_resource(&host, ToolkitMode::Suggest),
        ];
        for plan in plans {
            assert!(plan.question.ends_with(" plan for human approval."));
            assert!(plan
                .persona
                .contains("NOTHING you propose executes until a human approves it"));
            // Whatever it is set up as: this round asks.
            assert!(!plan.persona.contains(BYPASS_MODE));
        }
    }
}

#[test]
fn only_a_round_with_the_tool_rolls_a_recorded_change_back_first() {
    let cluster = cluster(TargetRemediationMode::Automatic, &[]);
    for mode in [ToolkitMode::Suggest, ToolkitMode::FullAuto] {
        let with_it = for_cluster(&cluster, mode, true).persona;
        assert!(with_it.contains("\n- Rollback first: when the Recent changes below mark a Kubernetes rollout on this cluster SUSPECT and what you find agrees that it caused the signal, roll it back with roll_back_change (its changeId) before any other change."));
        let without = for_cluster(&cluster, mode, false).persona;
        assert!(!without.contains("roll_back_change"));
    }
}

#[test]
fn a_cluster_whose_agent_changes_no_node_is_offered_no_change_of_one() {
    let offers = [
        "cordon/uncordon of one node",
        "kubectl uncordon <node>",
        "resources, drain, taint",
        "a node drain",
        "a node taint",
        "a patch of a Node",
    ];
    for set_up in RUNS_ON_ITS_OWN {
        for mode in [ToolkitMode::Suggest, ToolkitMode::FullAuto] {
            let mut cluster = cluster(set_up, &[]);
            for may_change_nodes in [true, false] {
                if let Some(posture) = &mut cluster.posture {
                    posture.allow_node_operations = may_change_nodes;
                }
                let told = for_cluster(&cluster, mode, true);
                let told = format!("{}\n{}", told.question, told.persona);
                for offer in offers {
                    assert_eq!(told.contains(offer), may_change_nodes, "{offer}: {told}");
                }
                assert!(told.contains("write in a protected namespace"), "{told}");
            }
        }
    }
}

#[test]
fn a_round_on_a_resource_knows_its_agent_and_the_changes_it_accepts() {
    for kind in AiResourceType::ALL {
        let place = resource(kind, TargetRemediationMode::Automatic, &[]);
        for mode in [ToolkitMode::Suggest, ToolkitMode::FullAuto] {
            let told = for_resource(&place, mode).persona;
            let policy = kind.to_policy_type();
            let accepts = get_write_command_guide(policy);
            let named = [
                "stepType ResourceCommand",
                "run_infrastructure_command",
                "\"prod\"",
                kind.agent_display_name(),
                accepts.as_str(),
                undo_examples(kind),
            ];
            for name in named.iter().chain(policy.info().programs) {
                assert!(told.contains(*name), "{name}: {told}");
            }
            // Its agent is never given a credential, and has no cluster.
            for other in ["credentialId", "kubectl"] {
                assert!(!told.contains(other), "{other}: {told}");
            }
        }
    }
}

/// An undo runs with nobody asked, so each one a round is shown must be a safe change.
#[test]
fn every_undo_a_round_is_shown_is_a_safe_change() {
    use AiResourceType as Kind;
    let vm = "xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions";
    let instance = "arn:aws:ec2:us-east-1:123456789012:instance/i-0abc1234def567890";
    let google = "//compute.googleapis.com/projects/shop-prod/zones/us-central1-a/instances/web-1";
    let cases = [
        (
            Kind::DockerHost,
            "docker start <container>",
            "docker start web".to_string(),
        ),
        (
            Kind::DockerHost,
            "docker unpause <container>",
            "docker unpause web".to_string(),
        ),
        (
            Kind::PodmanHost,
            "docker start <container>",
            "docker start web".to_string(),
        ),
        (
            Kind::DockerSwarmCluster,
            "docker service rollback <service>",
            "docker service rollback web".to_string(),
        ),
        (
            Kind::DockerSwarmCluster,
            "docker service scale <service>=<previous count>",
            "docker service scale web=3".to_string(),
        ),
        (
            Kind::ProxmoxCluster,
            "pvesh create /nodes/<node>/qemu/<vmid>/status/start",
            "pvesh create /nodes/pve1/qemu/100/status/start".to_string(),
        ),
        (
            Kind::VMwareVCenter,
            "govc vm.power -on /<datacenter>/vm/<folder>/<vm>",
            "govc vm.power -on /DC1/vm/shop/web-01".to_string(),
        ),
        (
            Kind::CephCluster,
            "ceph osd in <id>",
            "ceph osd in 3".to_string(),
        ),
        (
            Kind::CephCluster,
            "ceph osd unset noout",
            "ceph osd unset noout".to_string(),
        ),
        (
            Kind::Host,
            "systemctl start <unit>",
            "systemctl start nginx".to_string(),
        ),
        (
            Kind::OpenStackCloud,
            "openstack compute service set --enable <host> nova-compute",
            "openstack compute service set --enable compute-01 nova-compute".to_string(),
        ),
        (
            Kind::OpenStackCloud,
            "openstack network agent set --enable <agent id>",
            "openstack network agent set --enable f1fe06bd-337d-4ee0-b1df-3284823c1490".to_string(),
        ),
        (
            Kind::XcpNgPool,
            "xo-cli rest post vms/<vm uuid>/actions/start",
            format!("{vm}/start"),
        ),
        (
            Kind::XcpNgPool,
            "xo-cli rest post vms/<vm uuid>/actions/resume",
            format!("{vm}/resume"),
        ),
        (
            Kind::XcpNgPool,
            "xo-cli rest post vms/<vm uuid>/actions/unpause",
            format!("{vm}/unpause"),
        ),
        (
            Kind::AwsAccount,
            "cloud start-instance <resource>",
            format!("cloud start-instance {instance}"),
        ),
        (
            Kind::GoogleCloudProject,
            "cloud start-instance <resource>",
            format!("cloud start-instance {google}"),
        ),
    ];
    for (kind, shown, undo) in cases {
        assert!(undo_examples(kind).contains(shown), "{kind:?}: {shown}");
        let judged = evaluate_command(kind.to_policy_type(), &undo);
        assert_eq!(
            judged.tier,
            ResourceCommandTier::SafeWrite,
            "{kind:?}: {undo}"
        );
    }
    for kind in Kind::ALL {
        let shown = undo_examples(kind);
        if kind == Kind::DatabaseServer {
            assert!(shown.ends_with("so such a change has no rollbackCommand \u{2014} omit it"));
            continue;
        }
        let program = shown.split(' ').next().unwrap_or_default();
        let programs = kind.to_policy_type().info().programs;
        assert!(programs.contains(&program), "{kind:?}: {program}");
    }
    for undo in [
        "kubectl rollout undo deployment/web -n web",
        "kubectl scale deployment/web --replicas=3 -n web",
        "kubectl uncordon worker-1",
    ] {
        assert_eq!(
            ou_kubectl_policy::refusal_unattended(undo, &[], false),
            None,
            "{undo}"
        );
    }
}
