//! What a run is told of what it may name in its commands: the cases of
//! `InfrastructureInvestigationToolkit.test.ts` and `InfrastructureInvestigationToolkitCloud.test.ts`
//! that need no agent and no cloud.

use super::*;
use crate::auto_remediation::target_access::TargetRemediationMode;

const ID: Uuid = Uuid::from_u128(5);

/// A resource that can be looked at, without an agent.
fn ready(kind: AiResourceType, id: Uuid, name: &str) -> ResourceAiAccessStatus {
    ResourceAiAccessStatus {
        resource_type: kind,
        resource_id: id,
        resource_name: name.to_string(),
        is_ai_investigation_enabled: true,
        ai_remediation_mode: TargetRemediationMode::Disabled,
        ai_command_allowlist: Vec::new(),
        agent: None,
        gaps: Vec::new(),
        is_investigation_ready: true,
        is_remediation_ready: false,
    }
}

fn reach(resources: Vec<ResourceAiAccessStatus>) -> CommandReach {
    CommandReach::new(Vec::new(), resources)
}

fn aws() -> ResourceAiAccessStatus {
    ready(AiResourceType::AwsAccount, ID, "prod")
}

/// What the run is told of `tool`.
fn told(reach: &CommandReach, tool: &str) -> Option<LLMToolDefinition> {
    let mut definitions = reach.definitions().into_iter();
    definitions.find(|definition| definition.name == tool)
}

#[test]
fn a_cloud_account_is_offered_without_an_agent_with_its_reads() -> Result<(), String> {
    let reach = reach(vec![aws()]);
    assert_eq!(
        reach.tools(),
        ["list_command_targets", "run_infrastructure_command"]
    );
    let run = told(&reach, "run_infrastructure_command").ok_or("not told of the command")?;
    for said in [
        &*format!("- AWS account \"prod\" — resourceId: {ID} — programs: cloud"),
        "AWS account — read-only commands:\n- `cloud` runs one operation from a fixed catalog",
        "`cloud describe RESOURCE`",
        "`cloud read-logs ",
        "query_cloud_resource finds it",
        "The reads run on OneUptime through the account's read-only connection",
    ] {
        assert!(
            run.description.contains(said),
            "{said}\n{}",
            run.description
        );
    }
    // The run does not say what kind of resource it is: the reach knows.
    assert!(run.input_schema["properties"].get("resourceType").is_none());
    assert_eq!(
        run.input_schema["required"],
        json!(["resourceId", "command", "rationale"])
    );
    assert_eq!(reach.type_of_resource(ID), Ok("AwsAccount"));
    let elsewhere = reach.type_of_resource(Uuid::from_u128(9));
    assert!(elsewhere.is_err_and(|told| told.starts_with("resourceId is not one of the resources")));
    Ok(())
}

#[test]
fn kinds_that_share_a_policy_share_what_the_run_is_told_they_accept() -> Result<(), String> {
    let docker = ready(AiResourceType::DockerHost, ID, "web-1");
    let podman = ready(AiResourceType::PodmanHost, Uuid::from_u128(7), "web-2");
    let reach = reach(vec![aws(), podman, docker]);
    let run = told(&reach, "run_infrastructure_command").ok_or("not told of the command")?;
    let guide = "Docker host / Podman host — read-only commands:\n";
    assert_eq!(run.description.matches(guide).count(), 1);
    assert_eq!(
        run.description.matches(" — read-only commands:\n").count(),
        2
    );
    Ok(())
}

#[test]
fn what_cannot_be_looked_at_is_neither_offered_nor_told() {
    let unread = ResourceAiAccessStatus {
        is_investigation_ready: false,
        ..aws()
    };
    let reach = reach(vec![unread]);
    assert!(reach.tools().is_empty());
    assert!(reach.definitions().is_empty());
    assert!(reach.type_of_resource(ID).is_err());
}
