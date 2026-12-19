//! The port says what Node's TypeScript policy says, verdict by verdict.
//!
//! Each fixture in `fixtures/` was written by the TypeScript policy itself
//! (`node Scripts/RustCodegen/GenerateResourcePolicyFixtures.js`, from
//! `packages/Common/Utils/AiRemediation/Resource`) for every command its own tests name, every
//! example in its guides and a set of odd argvs: the tier, the reason, the verb, the targets,
//! whether a person must approve, the arguments and the display command; what an allowlist entry
//! of the same words is refused with, and whether it is broad; and what the agent's write scope
//! says of a change read-only, with its first target protected, and outside its write targets.

use ou_resource_policy::{
    describe_allowlist_pattern_problem, evaluate_argv, evaluate_command, get_read_command_guide,
    get_write_command_guide, get_write_scope_refusal, has_tool_policy, is_broad_allowlist_pattern,
    render_resource_display_command, tokenize_resource_command, AiResourceType,
    ResourceCommandPolicyResult,
};
use serde::Deserialize;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fixture {
    tool: String,
    resource_types: Vec<String>,
    read_command_guide: String,
    write_command_guide: String,
    commands: Vec<CommandCase>,
    argvs: Vec<ArgvCase>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Verdict {
    tier: String,
    reason: String,
    verb: String,
    targets: Vec<String>,
    #[serde(default)]
    requires_human: bool,
    program: Option<String>,
    args: Option<Vec<String>>,
    display_command: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommandCase {
    command: String,
    #[serde(flatten)]
    verdict: Verdict,
    allowlist_problem: Option<String>,
    broad: bool,
    scope: Option<Scope>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Scope {
    read_only: Option<String>,
    first_target_protected: Option<String>,
    outside_write_targets: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ArgvCase {
    argv: Vec<String>,
    #[serde(flatten)]
    verdict: Verdict,
}

/// What differs between Node's verdict and the port's, if anything.
fn compare(
    label: &str,
    expected: &Verdict,
    actual: &ResourceCommandPolicyResult,
    argv: Option<&[String]>,
    mismatches: &mut Vec<String>,
) {
    let default_program = argv
        .and_then(<[String]>::first)
        .cloned()
        .unwrap_or_default();
    let default_args = argv
        .and_then(|argv| argv.get(1..))
        .unwrap_or_default()
        .to_vec();
    let default_display = argv
        .map(render_resource_display_command)
        .unwrap_or_default();
    let mut differ = |what: &str, node: String, rust: String| {
        if node != rust {
            mismatches.push(format!(
                "{label}\n    {what}: node {node}\n    {what}: rust {rust}"
            ));
        }
    };
    differ(
        "tier",
        expected.tier.clone(),
        actual.tier.as_str().to_string(),
    );
    differ("reason", expected.reason.clone(), actual.reason.clone());
    differ("verb", expected.verb.clone(), actual.verb.clone());
    differ(
        "targets",
        format!("{:?}", expected.targets),
        format!("{:?}", actual.targets),
    );
    differ(
        "requiresHuman",
        expected.requires_human.to_string(),
        actual.requires_human.to_string(),
    );
    differ(
        "program",
        expected.program.clone().unwrap_or(default_program),
        actual.program.clone(),
    );
    differ(
        "args",
        format!("{:?}", expected.args.clone().unwrap_or(default_args)),
        format!("{:?}", actual.args),
    );
    differ(
        "displayCommand",
        expected.display_command.clone().unwrap_or(default_display),
        actual.display_command.clone(),
    );
}

/// What differs in tier, verb, targets or approval: what a type sharing the policy must agree on.
fn compare_shape(
    label: &str,
    expected: &Verdict,
    actual: &ResourceCommandPolicyResult,
    mismatches: &mut Vec<String>,
) {
    if expected.tier != actual.tier.as_str()
        || expected.verb != actual.verb
        || expected.targets != actual.targets
        || expected.requires_human != actual.requires_human
    {
        mismatches.push(format!(
            "{label}\n    node {} {} {:?} {}\n    rust {} {} {:?} {}",
            expected.tier,
            expected.verb,
            expected.targets,
            expected.requires_human,
            actual.tier.as_str(),
            actual.verb,
            actual.targets,
            actual.requires_human
        ));
    }
}

fn holds_to_node(fixture_text: &str) -> TestResult {
    let fixture: Fixture = serde_json::from_str(fixture_text)?;
    let mut mismatches: Vec<String> = Vec::new();
    // The fixture was written for its first resource type: that one is held to every word. A
    // type that shares the policy (Podman with Docker) is held to the same tiers, verbs and
    // targets; its refusals name its own agent.
    for (position, type_name) in fixture.resource_types.iter().enumerate() {
        let every_word = position == 0;
        let resource_type = AiResourceType::from_wire_name(type_name)
            .ok_or_else(|| format!("{} names no resource type {type_name}", fixture.tool))?;
        assert!(
            has_tool_policy(resource_type),
            "{type_name} has no tool policy, but its fixture is here"
        );
        assert_eq!(
            get_read_command_guide(resource_type),
            fixture.read_command_guide
        );
        assert_eq!(
            get_write_command_guide(resource_type),
            fixture.write_command_guide
        );
        for case in &fixture.commands {
            let argv = tokenize_resource_command(&case.command).ok();
            let result = evaluate_command(resource_type, &case.command);
            let label = format!("{type_name} {:?}", case.command);
            if !every_word {
                compare_shape(&label, &case.verdict, &result, &mut mismatches);
                continue;
            }
            compare(
                &label,
                &case.verdict,
                &result,
                argv.as_deref(),
                &mut mismatches,
            );
            let problem = describe_allowlist_pattern_problem(resource_type, &case.command);
            if problem != case.allowlist_problem {
                mismatches.push(format!(
                    "{label}\n    allowlist: node {:?}\n    allowlist: rust {problem:?}",
                    case.allowlist_problem
                ));
            }
            let broad = is_broad_allowlist_pattern(resource_type, &case.command);
            if broad != case.broad {
                mismatches.push(format!(
                    "{label}\n    broad: node {} rust {broad}",
                    case.broad
                ));
            }
            if let Some(scope) = &case.scope {
                let first: Vec<String> = result.targets.iter().take(1).cloned().collect();
                for (posture, node, rust) in [
                    (
                        "readOnly",
                        &scope.read_only,
                        get_write_scope_refusal(&result, false, &[], &[], resource_type),
                    ),
                    (
                        "firstTargetProtected",
                        &scope.first_target_protected,
                        get_write_scope_refusal(&result, true, &[], &first, resource_type),
                    ),
                    (
                        "outsideWriteTargets",
                        &scope.outside_write_targets,
                        get_write_scope_refusal(
                            &result,
                            true,
                            &["placeholder-target-*".to_string()],
                            &[],
                            resource_type,
                        ),
                    ),
                ] {
                    if *node != rust {
                        mismatches.push(format!(
                            "{label}\n    {posture}: node {node:?}\n    {posture}: rust {rust:?}"
                        ));
                    }
                }
            }
        }
        for case in &fixture.argvs {
            let result = evaluate_argv(resource_type, &case.argv);
            let label = format!("{type_name} argv {:?}", case.argv);
            if !every_word {
                compare_shape(&label, &case.verdict, &result, &mut mismatches);
                continue;
            }
            compare(
                &label,
                &case.verdict,
                &result,
                Some(&case.argv),
                &mut mismatches,
            );
        }
    }
    let total = fixture.commands.len() + fixture.argvs.len();
    assert!(
        mismatches.is_empty(),
        "{} of {total} {} verdicts differ from Node's:\n{}",
        mismatches.len(),
        fixture.tool,
        mismatches
            .iter()
            .take(25)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    Ok(())
}

#[test]
fn the_host_policy_says_what_node_says() -> TestResult {
    holds_to_node(include_str!("fixtures/host.json"))
}

#[test]
fn the_docker_engine_policy_says_what_node_says() -> TestResult {
    holds_to_node(include_str!("fixtures/docker_engine.json"))
}

#[test]
fn the_docker_swarm_policy_says_what_node_says() -> TestResult {
    holds_to_node(include_str!("fixtures/docker_swarm.json"))
}

#[test]
fn the_proxmox_policy_says_what_node_says() -> TestResult {
    holds_to_node(include_str!("fixtures/proxmox.json"))
}

#[test]
fn the_govc_policy_says_what_node_says() -> TestResult {
    holds_to_node(include_str!("fixtures/govc.json"))
}

#[test]
fn the_ceph_policy_says_what_node_says() -> TestResult {
    holds_to_node(include_str!("fixtures/ceph.json"))
}

#[test]
fn the_aws_cloud_policy_says_what_node_says() -> TestResult {
    holds_to_node(include_str!("fixtures/cloud_aws.json"))
}

#[test]
fn the_azure_cloud_policy_says_what_node_says() -> TestResult {
    holds_to_node(include_str!("fixtures/cloud_azure.json"))
}

#[test]
fn the_google_cloud_policy_says_what_node_says() -> TestResult {
    holds_to_node(include_str!("fixtures/cloud_gcp.json"))
}

#[test]
fn the_xcp_ng_policy_says_what_node_says() -> TestResult {
    holds_to_node(include_str!("fixtures/xcp_ng.json"))
}

#[test]
fn the_database_policy_says_what_node_says() -> TestResult {
    holds_to_node(include_str!("fixtures/database.json"))
}

#[test]
fn the_openstack_policy_says_what_node_says() -> TestResult {
    holds_to_node(include_str!("fixtures/openstack.json"))
}
