//! What each round is told to do. A person finds the same sections in the text of every round,
//! and the round after it goes on from them.

use ou_resource_policy::{
    evaluate_command, evaluate_for_auto_execution, AutoExecutionVerdict, ResourceCommandTier,
};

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

/// What a round may do about a change.
#[derive(Debug, PartialEq)]
enum Runs {
    /// It makes the change with nobody asked.
    Alone,
    /// So it does where approvals are bypassed or the allowlist names the command. Elsewhere it asks.
    Asked,
    /// It asks, whatever is set up.
    AlwaysAsked,
    Never,
}

/// A change as the words say it, and commands that make it.
type Change<C> = (&'static str, Runs, Vec<C>);

/// `words` with a # for each of the changes, which they name one after another.
fn around<C>(words: &str, changes: &[Change<C>]) -> String {
    let (mut told, mut rest) = (String::new(), words);
    for (change, _, _) in changes {
        let (before, after) = rest.split_once(change).unwrap_or((rest, ""));
        told = format!("{told}{before}#");
        rest = after;
    }
    told + rest
}

fn on_a_cluster(command: &str) -> Runs {
    let command = format!("kubectl {command}");
    let allowlist = [command.clone()];
    let is_free = |allowlist: &[String], bypasses_approval| {
        ou_kubectl_policy::refusal_unattended(&command, allowlist, bypasses_approval).is_none()
    };
    let tier = ou_kubectl_policy::evaluate_command(&command).tier;
    if tier == ou_kubectl_policy::KubectlCommandTier::Denied {
        Runs::Never
    } else if is_free(&[], false) {
        Runs::Alone
    } else if is_free(&allowlist, true) {
        Runs::Asked
    } else {
        Runs::AlwaysAsked
    }
}

fn on_a_resource(kind: AiResourceType, command: &str) -> Runs {
    let allowlist = [command.to_string()];
    let judge = |allowlist: &[String], bypasses_approval| {
        let kind = kind.to_policy_type();
        evaluate_for_auto_execution(kind, command, allowlist, bypasses_approval).verdict
    };
    match (judge(&[], false), judge(&allowlist, true)) {
        (_, AutoExecutionVerdict::Denied) => Runs::Never,
        (AutoExecutionVerdict::AutoApproved, _) => Runs::Alone,
        (_, AutoExecutionVerdict::AutoApproved) => Runs::Asked,
        (_, AutoExecutionVerdict::RequiresApproval) => Runs::AlwaysAsked,
    }
}

/// A round is told of the changes to a cluster what the command policy makes of them.
#[test]
fn the_changes_to_a_cluster_are_judged_as_a_round_is_told() {
    let safe = vec![
        (
            "rollout restart/undo/pause/resume of one workload",
            Runs::Alone,
            vec![
                "rollout restart deployment/web -n web",
                "rollout undo deployment/web -n web",
                "rollout pause deployment/web -n web",
                "rollout resume deployment/web -n web",
            ],
        ),
        (
            "scale of one workload to a non-zero replica count",
            Runs::Alone,
            vec!["scale deployment/web --replicas=3 -n web"],
        ),
        (
            "delete of one named pod",
            Runs::Alone,
            vec!["delete pod web-1 -n web"],
        ),
        (
            "cordon/uncordon of one node",
            Runs::Alone,
            vec!["cordon worker-1", "uncordon worker-1"],
        ),
        (
            "label/annotate of one pod or workload with unreserved keys",
            Runs::Alone,
            vec![
                "label pod web-1 team=shop -n web",
                "annotate deployment/web note=restarted -n web",
            ],
        ),
    ];
    let riskier = vec![
        (
            "patch",
            Runs::Asked,
            vec![r#"patch deployment/web -n web -p '{"spec":{"replicas":2}}'"#],
        ),
        (
            "set image/env/resources",
            Runs::Asked,
            vec![
                "set image deployment/web web=shop:2 -n web",
                "set env deployment/web LOG_LEVEL=debug -n web",
                "set resources deployment/web --limits=memory=1Gi -n web",
            ],
        ),
        (
            "drain",
            Runs::AlwaysAsked,
            vec!["drain worker-1 --ignore-daemonsets"],
        ),
        (
            "taint",
            Runs::AlwaysAsked,
            vec!["taint nodes worker-1 dedicated=db:NoSchedule"],
        ),
        (
            "scale to zero",
            Runs::Asked,
            vec!["scale deployment/web --replicas=0 -n web"],
        ),
        (
            "deleting a workload or a job",
            Runs::Asked,
            vec!["delete deployment/web -n web", "delete job/migrate -n web"],
        ),
        (
            "create job --from=cronjob/<name>",
            Runs::Asked,
            vec!["create job migrate-now --from=cronjob/migrate -n web"],
        ),
        (
            "any change that touches several objects at once",
            Runs::Asked,
            vec![
                "rollout restart deployment -l app=web -n web",
                "rollout restart deployment --all -n web",
                "rollout restart deployment/web deployment/api -n web",
                "rollout restart deployment -n web",
                "delete pod -l app=web -n web",
                "label pod web-1 web-2 team=shop -n web",
            ],
        ),
    ];
    let always_asks = vec![
        (
            "kube-system",
            Runs::AlwaysAsked,
            vec!["rollout restart deployment/coredns -n kube-system"],
        ),
        (
            "kube-public",
            Runs::AlwaysAsked,
            vec!["rollout restart deployment/web -n kube-public"],
        ),
        (
            "kube-node-lease",
            Runs::AlwaysAsked,
            vec!["rollout restart deployment/web -n kube-node-lease"],
        ),
        (
            "a node drain",
            Runs::AlwaysAsked,
            vec!["drain worker-1 --ignore-daemonsets"],
        ),
        (
            "a node taint",
            Runs::AlwaysAsked,
            vec!["taint nodes worker-1 dedicated=db:NoSchedule"],
        ),
        (
            "a patch of a Node",
            Runs::AlwaysAsked,
            vec![r#"patch node worker-1 -p '{"spec":{"unschedulable":true}}'"#],
        ),
    ];
    let never = vec![
        ("exec", Runs::Never, vec!["exec web-1 -n web -- sh"]),
        ("cp", Runs::Never, vec!["cp web-1:/tmp/x /tmp/x -n web"]),
        ("port-forward", Runs::Never, vec!["port-forward pod/web-1 8080:80 -n web"]),
        ("run", Runs::Never, vec!["run web --image=shop:2 -n web"]),
        ("apply", Runs::Never, vec!["apply -f web.yaml"]),
        ("edit", Runs::Never, vec!["edit deployment/web -n web"]),
        (
            "deleting namespaces/volumes/nodes/secrets/CRDs",
            Runs::Never,
            vec![
                "delete namespace web",
                "delete pv data",
                "delete pvc/data -n web",
                "delete node worker-1",
                "delete secret db -n web",
                "delete crd shops.example.com",
            ],
        ),
        (
            "any write to RBAC, admission-webhook or API-extension objects",
            Runs::Never,
            vec![
                "create rolebinding web --clusterrole=view --serviceaccount=web:default -n web",
                "annotate validatingwebhookconfiguration/checks note=x",
                "label apiservice/v1.example.com team=shop",
            ],
        ),
        (
            "create deployment/cronjob/job with --image",
            Runs::Never,
            vec![
                "create deployment web --image=shop:2 -n web",
                "create cronjob nightly --image=shop:2 --schedule=@daily -n web",
                "create job migrate --image=shop:2 -n web",
            ],
        ),
        (
            "a patch whose body is not JSON or that changes a pod's identity, privileges, host access, Secrets or command",
            Runs::Never,
            vec![
                "patch deployment/web -n web -p 'spec: {replicas: 2}'",
                r#"patch deployment/web -n web -p '{"spec":{"template":{"spec":{"serviceAccountName":"web"}}}}'"#,
                r#"patch deployment/web -n web -p '{"spec":{"template":{"spec":{"hostNetwork":true}}}}'"#,
                r#"patch deployment/web -n web -p '{"spec":{"template":{"spec":{"containers":[{"name":"web","securityContext":{"privileged":true}}]}}}}'"#,
                r#"patch deployment/web -n web -p '{"spec":{"template":{"spec":{"containers":[{"name":"web","envFrom":[{"secretRef":{"name":"db"}}]}]}}}}'"#,
                r#"patch deployment/web -n web -p '{"spec":{"template":{"spec":{"containers":[{"name":"web","command":["sh"]}]}}}}'"#,
            ],
        ),
    ];
    for (words, changes, said) in [
        (
            kubectl_safe_changes(true),
            safe,
            "#, #, #, #, and # \u{2014} each on exactly ONE named object (TYPE/NAME, e.g. deployment/web), never a selector, --all, several names or a bare kind",
        ),
        (kubectl_riskier_changes(true), riskier, "#, #, #, #, #, #, #, and #"),
        (
            kubectl_always_asks(true),
            always_asks,
            "write in a protected namespace (#, #, #), #, # and # always need a human, in every mode \u{2014} Bypass approval and the allowlist included",
        ),
        (
            KUBECTL_NEVER_RUNS.to_string(),
            never,
            "destructive commands never run, even with approval: #, #, #, #, #, #, #, #, #, and #",
        ),
    ] {
        // No change is named without a command here.
        assert_eq!(around(&words, &changes), said, "{words}");
        for (change, runs, commands) in changes {
            for command in commands {
                assert_eq!(on_a_cluster(command), runs, "{change}: {command}");
            }
        }
    }
}

/// And so it is of the changes to a resource.
#[test]
fn the_changes_to_a_resource_are_judged_as_a_round_is_told() {
    use AiResourceType as Kind;
    let safe = vec![
        (
            "restart or start one container",
            Runs::Alone,
            vec![
                (Kind::DockerHost, "docker restart web"),
                (Kind::PodmanHost, "docker start web"),
            ],
        ),
        (
            "a rolling restart of one service",
            Runs::Alone,
            vec![(
                Kind::DockerSwarmCluster,
                "docker service update --force web",
            )],
        ),
        (
            "start one VM",
            Runs::Alone,
            vec![
                (
                    Kind::ProxmoxCluster,
                    "pvesh create /nodes/pve1/qemu/100/status/start",
                ),
                (Kind::VMwareVCenter, "govc vm.power -on /DC1/vm/web-01"),
            ],
        ),
        (
            "restart one unit",
            Runs::Alone,
            vec![(Kind::Host, "systemctl restart nginx")],
        ),
        (
            "cancel one query",
            Runs::Alone,
            vec![(Kind::DatabaseServer, "db cancel-query 4242")],
        ),
    ];
    let riskier = vec![
        (
            "stop, kill or pause a container",
            Runs::Asked,
            vec![
                (Kind::DockerHost, "docker stop web"),
                (Kind::DockerHost, "docker kill -s TERM web"),
                (Kind::DockerHost, "docker pause web"),
            ],
        ),
        (
            "update limits",
            Runs::Asked,
            vec![(Kind::DockerHost, "docker update --cpus 1.5 web")],
        ),
        (
            "scale a service to zero",
            Runs::Asked,
            vec![(Kind::DockerSwarmCluster, "docker service scale web=0")],
        ),
        (
            "shut down, power off or reset a VM",
            Runs::Asked,
            vec![
                (
                    Kind::ProxmoxCluster,
                    "pvesh create /nodes/pve1/qemu/100/status/shutdown",
                ),
                (Kind::VMwareVCenter, "govc vm.power -off web-01"),
                (Kind::VMwareVCenter, "govc vm.power -reset web-01"),
            ],
        ),
        (
            "mark an OSD out",
            Runs::Asked,
            vec![(Kind::CephCluster, "ceph osd out 3")],
        ),
        (
            "stop a unit",
            Runs::Asked,
            vec![(Kind::Host, "systemctl stop nginx")],
        ),
        (
            "terminate a session",
            Runs::Asked,
            vec![(Kind::DatabaseServer, "db terminate-session 4242")],
        ),
        (
            "a change to several objects at once",
            Runs::Asked,
            vec![(Kind::DockerHost, "docker restart web api")],
        ),
    ];
    let always_asks = vec![
        (
            "draining a Swarm node",
            Runs::AlwaysAsked,
            vec![(
                Kind::DockerSwarmCluster,
                "docker node update --availability drain node-1",
            )],
        ),
        (
            "migrating a VM",
            Runs::AlwaysAsked,
            vec![(
                Kind::ProxmoxCluster,
                "pvesh create /nodes/pve1/qemu/100/migrate --target pve2",
            )],
        ),
        (
            "putting an ESXi host into maintenance",
            Runs::AlwaysAsked,
            vec![(Kind::VMwareVCenter, "govc host.maintenance.enter esx-01")],
        ),
        (
            "killing a process on a host",
            Runs::AlwaysAsked,
            vec![(Kind::Host, "kill -TERM 1234")],
        ),
    ];
    let never = vec![
        (
            "exec",
            Runs::Never,
            vec![(Kind::DockerHost, "docker exec web sh")],
        ),
        (
            "run",
            Runs::Never,
            vec![(Kind::DockerHost, "docker run nginx")],
        ),
        ("rm", Runs::Never, vec![(Kind::DockerHost, "docker rm web")]),
        (
            "prune",
            Runs::Never,
            vec![(Kind::DockerHost, "docker system prune -af")],
        ),
        (
            "deleting or destroying anything",
            Runs::Never,
            vec![(Kind::VMwareVCenter, "govc vm.destroy web-01")],
        ),
        (
            "anything that reads or changes credentials",
            Runs::Never,
            vec![
                (Kind::CephCluster, "ceph auth get client.admin"),
                (Kind::CephCluster, "ceph auth del client.x"),
            ],
        ),
        (
            "anything the resource's command policy does not know",
            Runs::Never,
            vec![(Kind::Host, "shopctl restart")],
        ),
        (
            "pipes",
            Runs::Never,
            vec![(Kind::Host, "systemctl restart nginx | tee /tmp/x")],
        ),
        (
            "redirects",
            Runs::Never,
            vec![(Kind::Host, "journalctl -n 10 > /tmp/x")],
        ),
        (
            ";",
            Runs::Never,
            vec![(Kind::Host, "systemctl restart nginx; uptime")],
        ),
        (
            "&&",
            Runs::Never,
            vec![(Kind::Host, "systemctl restart nginx && uptime")],
        ),
        (
            "$( )",
            Runs::Never,
            vec![(Kind::Host, "systemctl restart $(cat unit)")],
        ),
        (
            "sudo",
            Runs::Never,
            vec![(Kind::Host, "sudo systemctl restart nginx")],
        ),
    ];
    for (words, changes, said) in [
        (
            RESOURCE_SAFE_CHANGES,
            safe,
            "a reversible change to exactly ONE named object \u{2014} #, #, #, #, # \u{2014} never several objects at once",
        ),
        (
            RESOURCE_RISKIER_CHANGES,
            riskier,
            "a change that can take something down or alter what runs \u{2014} #, #, #, #, #, #, # \u{2014} and #",
        ),
        (
            RESOURCE_ALWAYS_ASKS,
            always_asks,
            "change the resource's command policy marks as always needing a human (#, #, #, #, ...) always needs a human, in every mode \u{2014} Bypass approval and the allowlist included",
        ),
        (
            RESOURCE_NEVER_RUNS,
            never,
            "destructive commands never run, even with approval: #, #, #, #, #, #, #, and anything written as a shell line (#, #, #, #, #, #)",
        ),
    ] {
        assert_eq!(around(words, &changes), said, "{words}");
        for (change, runs, commands) in changes {
            for (kind, command) in commands {
                assert_eq!(on_a_resource(kind, command), runs, "{change}: {command}");
            }
        }
    }
}
