//! The cases of `ResourceAiAccessService.test.ts` and `ResourceAiAccessServiceCloud.test.ts` about
//! what keeps OneUptime AI from a resource.

use serde_json::json;

use super::*;

const READY: Project = Project {
    is_ai_enabled: true,
    has_llm_provider: true,
    is_out_of_credits: false,
};

fn now() -> DateTime<Utc> {
    DateTime::from_timestamp(1_798_192_800, 0).unwrap_or_default()
}

/// A resource whose investigation and fixes are on, without an agent.
fn resource(kind: AiResourceType) -> Resource<'static> {
    Resource {
        kind,
        id: Uuid::from_u128(4),
        identifier: Some("web-1"),
        is_investigated: true,
        is_fixed: true,
        is_configured: false,
        has_cloud_connection: kind.is_cloud(),
        agent: None,
        project: READY,
    }
}

/// What an agent that may change everything reports of a resource it reaches.
fn report(kind: AiResourceType) -> Value {
    json!({
        "resourceType": kind.info().wire_name,
        "resourceIdentifier": "web-1",
        "allowWrites": true,
        "writeTargets": [],
        "protectedTargets": [],
        "reachable": true,
    })
}

/// The report with `key` changed.
fn with(mut report: Value, key: &str, value: Value) -> Value {
    if let Some(report) = report.as_object_mut() {
        report.insert(key.to_string(), value);
    }
    report
}

/// An agent that reported just now.
fn online(posture: &Value) -> Agent<'_> {
    Agent {
        connection_status: Some("connected"),
        last_alive_at: Some(now()),
        posture: Some(posture),
    }
}

/// What is missing for the resource while its agent reports `posture`.
fn with_agent(resource: Resource<'_>, posture: &Value) -> Vec<Gap> {
    let agent = Some(online(posture));
    gaps(&Resource { agent, ..resource }, now())
}

fn codes(gaps: &[Gap]) -> Vec<&'static str> {
    gaps.iter().map(|gap| gap.code).collect()
}

fn blocks(gaps: &[Gap]) -> (bool, bool) {
    (
        gaps.iter().any(|gap| gap.blocks_investigation),
        gaps.iter().any(|gap| gap.blocks_fixes),
    )
}

#[test]
fn nothing_is_missing_with_an_agent_that_reaches_the_resource_and_may_change_it() {
    for kind in AiResourceType::ALL {
        let gaps = with_agent(resource(kind), &report(kind));
        assert!(gaps.is_empty(), "{kind:?}: {gaps:?}");
    }
}

#[test]
fn an_agent_is_online_while_it_reports() {
    let minutes_ago = |minutes: i64| Some(now() - Duration::minutes(minutes));
    assert!(is_online(Some("connected"), minutes_ago(4), now()));
    assert!(!is_online(Some("connected"), minutes_ago(6), now()));
    assert!(!is_online(Some("connected"), None, now()));
    assert!(!is_online(Some("disconnected"), minutes_ago(0), now()));
    assert!(!is_online(None, minutes_ago(0), now()));
}

#[test]
fn without_an_agent_it_says_what_to_install_for_this_resource() {
    let docker = gaps(&resource(AiResourceType::DockerHost), now());
    // No agent, so none that is read-only on top.
    assert_eq!(codes(&docker), [AGENT_NOT_CONNECTED]);
    assert_eq!(blocks(&docker), (true, true));
    assert_eq!(docker[0].title, "No Docker AI agent is connected");
    assert_eq!(docker[0].next_step, "Install the Docker AI agent next to this Docker host's telemetry collector: run the oneuptime/resource-ai-agent image with ONEUPTIME_AI_AGENT_RESOURCE_TYPE=docker and DOCKER_HOST_NAME=web-1. The complete snippet is on the Docker host's AI agent page (AI → AI agent).");
    assert!(docker[0].is_the_agent());

    let database = gaps(&resource(AiResourceType::DatabaseServer), now());
    let by_its_id = format!(
        "ONEUPTIME_AI_AGENT_RESOURCE_TYPE=database and DATABASE_SERVER_ID={}.",
        Uuid::from_u128(4)
    );
    assert!(database[0].next_step.contains(&by_its_id));

    let id = Uuid::from_u128(4);
    for kind in AiResourceType::ALL {
        let step = install_the_agent(kind, id, None);
        if kind.is_cloud() {
            assert!(step.contains("\"Let AI fix problems\""), "{step}");
            assert!(
                step.contains("Cloud AI agent") && !step.contains("collector"),
                "{step}"
            );
        } else {
            assert!(step.contains("ONEUPTIME_AI_AGENT_RESOURCE_TYPE="), "{step}");
            assert_eq!(
                step.contains("set to the name its collector reports"),
                kind != AiResourceType::DatabaseServer,
                "{step}"
            );
        }
    }
}

#[test]
fn an_agent_that_was_not_heard_of_lately_is_offline() {
    let posture = report(AiResourceType::DockerHost);
    let silent = |connection_status, last_alive_at| {
        let agent = Some(Agent {
            connection_status,
            last_alive_at,
            posture: Some(&posture),
        });
        let docker = resource(AiResourceType::DockerHost);
        gaps(&Resource { agent, ..docker }, now())
    };
    let half_an_hour_ago = Some(now() - Duration::minutes(30));
    let gone = silent(Some("connected"), half_an_hour_ago);
    assert_eq!(codes(&gone), [AGENT_OFFLINE]);
    assert_eq!(blocks(&gone), (true, true));
    assert_eq!(gone[0].title, "The Docker AI agent is offline");
    assert_eq!(gone[0].next_step, "It last reported in at Dec 25, 2026, 09:30 UTC. Check that its container is running and can reach your OneUptime URL (its logs say why it cannot).");

    let signed_off = silent(Some("disconnected"), Some(now()));
    assert!(signed_off[0].next_step.contains(
        "Dec 25, 2026, 10:00 UTC and then signed off (it was stopped, restarted or reset). Check"
    ));
    let never = silent(Some("connected"), None);
    assert!(never[0].next_step.contains("at an unknown time. Check"));
}

#[test]
fn an_agent_that_does_not_reach_its_resource_says_why_and_what_to_check() {
    let docker = AiResourceType::DockerHost;
    let refused = with(report(docker), "reachable", json!(false));
    let refused = with(refused, "reachError", json!("socket not found"));
    let gaps = with_agent(resource(docker), &refused);
    assert_eq!(codes(&gaps), [AGENT_CANNOT_REACH]);
    assert_eq!(blocks(&gaps), (true, true));
    assert_eq!(
        gaps[0].title,
        "The Docker AI agent cannot reach this Docker host"
    );
    assert_eq!(gaps[0].next_step, "Its last check failed: socket not found. Check that the Docker socket (/var/run/docker.sock) is mounted into the agent's container, then use \"Test connection\" on the Docker host's AI agent page (AI → AI agent).");

    // An agent that does not look at its resource does not say that it cannot reach it.
    let silent =
        json!({ "resourceType": "DockerHost", "resourceIdentifier": "web-1", "allowWrites": true });
    assert!(with_agent(resource(docker), &silent).is_empty());
}

#[test]
fn an_agent_is_not_trusted_without_a_report_on_this_resource() {
    let docker = AiResourceType::DockerHost;
    let nameless = with(report(docker), "resourceIdentifier", json!(" "));
    for posture in [
        json!(null),
        json!("nope"),
        report(AiResourceType::Host),
        nameless,
    ] {
        let gaps = with_agent(resource(docker), &posture);
        assert!(codes(&gaps).contains(&AGENT_CANNOT_REACH), "{posture}");
        assert_eq!(blocks(&gaps), (true, true), "{posture}");
        assert_eq!(
            gaps[0].title,
            "The Docker AI agent has not reported that it can reach this Docker host"
        );
    }
}

#[test]
fn what_is_turned_off_blocks_itself_alone_and_says_where_to_turn_it_on() {
    let docker = resource(AiResourceType::DockerHost);
    let mut posture = report(AiResourceType::DockerHost);
    let not_investigated = Resource {
        is_investigated: false,
        ..docker
    };
    let gaps = with_agent(not_investigated, &posture);
    assert_eq!(codes(&gaps), ["investigation_disabled"]);
    assert_eq!(blocks(&gaps), (true, false));
    assert_eq!(
        gaps[0].next_step,
        "Turn on AI investigation on the Docker host's AI agent page (AI → AI agent)."
    );

    // Fixes that are off do not ask for an agent that may make them.
    let not_fixed = Resource {
        is_fixed: false,
        ..docker
    };
    posture = with(posture, "allowWrites", json!(false));
    let gaps = with_agent(not_fixed, &posture);
    assert_eq!(codes(&gaps), ["remediation_disabled"]);
    assert_eq!(blocks(&gaps), (false, true));

    // Where the agent was told them, they are set where it runs; what it only assumes, a person's
    // choice here comes before.
    let told = with(
        posture.clone(),
        "aiSettings",
        json!({ "isConfigured": true }),
    );
    let gaps = with_agent(not_fixed, &told);
    assert!(gaps[0].next_step.starts_with("Set ONEUPTIME_AI_FIXES to ask-for-approval, automatic or bypass-approval (and ONEUPTIME_AI_ALLOW_WRITES=true) where the Docker AI agent runs"));
    let assumed = with(posture, "aiSettings", json!({ "isConfigured": false }));
    let chosen_here = Resource {
        is_configured: true,
        ..not_fixed
    };
    let gaps = with_agent(chosen_here, &assumed);
    assert!(gaps[0]
        .next_step
        .starts_with("Set \"Fixes\" to \"Ask for approval\""));
}

#[test]
fn an_agent_that_only_reads_blocks_fixes_and_names_its_setting() {
    let docker = resource(AiResourceType::DockerHost);
    let reads = with(
        report(AiResourceType::DockerHost),
        "allowWrites",
        json!(false),
    );
    let gaps = with_agent(docker, &reads);
    assert_eq!(codes(&gaps), ["remediation_write_access_missing"]);
    assert_eq!(blocks(&gaps), (false, true));
    assert_eq!(gaps[0].title, "The Docker AI agent is read-only");
    assert_eq!(gaps[0].next_step, "Set ONEUPTIME_AI_ALLOW_WRITES=true on the Docker AI agent and restart it (ONEUPTIME_AI_WRITE_TARGETS limits what it may change).");

    let why = with(
        reads,
        "writesOffReason",
        json!("ONEUPTIME_AI_WRITE_TARGETS names no container."),
    );
    let gaps = with_agent(docker, &why);
    assert_eq!(
        gaps[0].next_step,
        "ONEUPTIME_AI_WRITE_TARGETS names no container. Then restart the Docker AI agent."
    );
}

#[test]
fn a_credential_for_changes_that_does_not_work_is_said_before_a_fix_needs_it() {
    let fails = json!({ "writeCredentialWorks": false });
    let why = json!({ "writeCredentialWorks": false, "writeCredentialProblem": "Keystone answered 401." });
    let of = |kind, details: &Value| {
        let posture = with(report(kind), "details", details.clone());
        let gaps = with_agent(resource(kind), &posture);
        assert_eq!(
            blocks(&gaps),
            (false, !gaps.is_empty()),
            "a read needs no credential for changes"
        );
        gaps.into_iter()
            .map(|gap| (gap.title, gap.next_step))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        of(AiResourceType::OpenStackCloud, &fails),
        [(
            "The OpenStack AI agent's credential for changes does not work".to_string(),
            "It did not log in. Make it again, as the OpenStack agent's README says.".to_string()
        )]
    );
    assert_eq!(
        of(AiResourceType::OpenStackCloud, &why)[0].1,
        "Keystone answered 401."
    );
    assert_eq!(
        of(AiResourceType::XcpNgPool, &fails)[0].0,
        "The XCP-ng AI agent's token for changes does not work"
    );
    assert!(of(AiResourceType::Host, &fails).is_empty());
}

#[test]
fn what_the_project_lacks_blocks_both() {
    let posture = report(AiResourceType::DockerHost);
    for (project, code) in [
        (
            Project {
                is_ai_enabled: false,
                ..READY
            },
            "ai_disabled_for_project",
        ),
        (
            Project {
                has_llm_provider: false,
                ..READY
            },
            "llm_provider_missing",
        ),
        (
            Project {
                is_out_of_credits: true,
                ..READY
            },
            "ai_balance_insufficient",
        ),
    ] {
        let docker = Resource {
            project,
            ..resource(AiResourceType::DockerHost)
        };
        let gaps = with_agent(docker, &posture);
        assert_eq!(codes(&gaps), [code]);
        assert_eq!(blocks(&gaps), (true, true));
    }
}

#[test]
fn a_cloud_account_is_looked_at_without_an_agent_through_its_connection() {
    for kind in AiResourceType::ALL
        .into_iter()
        .filter(|kind| kind.is_cloud())
    {
        let gaps = gaps(&resource(kind), now());
        // The missing agent blocks only fixes.
        assert_eq!(codes(&gaps), [AGENT_NOT_CONNECTED], "{kind:?}");
        assert_eq!(blocks(&gaps), (false, true), "{kind:?}");
        let noun = kind.info().sentence_name;
        assert_eq!(gaps[0].next_step, format!("To let OneUptime AI fix problems in this {noun}, use \"Let AI fix problems\" on the account's Overview (or the {noun}'s AI agent page (AI → AI agent)) and run the command it shows in the cloud's own shell: it creates the Cloud AI agent's role and starts the agent, which connects on its own."));
    }
}

#[test]
fn an_agent_of_a_cloud_account_that_does_not_work_blocks_only_fixes() {
    let aws = AiResourceType::AwsAccount;
    let posture = report(aws);
    let an_hour_ago = Agent {
        last_alive_at: Some(now() - Duration::minutes(60)),
        ..online(&posture)
    };
    let offline = Resource {
        agent: Some(an_hour_ago),
        ..resource(aws)
    };
    let offline = gaps(&offline, now());
    assert_eq!(codes(&offline), [AGENT_OFFLINE]);
    assert_eq!(blocks(&offline), (false, true));

    let shut_out = with(posture.clone(), "reachable", json!(false));
    let shut_out = with_agent(resource(aws), &shut_out);
    assert_eq!(codes(&shut_out), [AGENT_CANNOT_REACH]);
    assert_eq!(blocks(&shut_out), (false, true));
}

#[test]
fn a_cloud_account_no_connection_reads_is_said_to_be_that() {
    let unread = Resource {
        has_cloud_connection: false,
        ..resource(AiResourceType::AwsAccount)
    };
    let gaps = with_agent(unread, &report(AiResourceType::AwsAccount));
    assert_eq!(codes(&gaps), [CONNECTION_MISSING]);
    assert_eq!(blocks(&gaps), (true, false));
    assert_eq!(gaps[0].title, "No cloud connection reads this AWS account");
    assert!(gaps[0].next_step.contains("Cloud → Connect"));
    assert!(!gaps[0].is_the_agent());
}

#[test]
fn a_cloud_agent_that_changes_as_itself_is_told_and_blocks_nothing() {
    let aws = AiResourceType::AwsAccount;
    let of = |details: Value| {
        let posture = with(report(aws), "details", details);
        with_agent(resource(aws), &posture)
    };
    let gaps = of(json!({ "cloudProvider": "aws" }));
    assert_eq!(codes(&gaps), ["cloud_agent_changes_as_itself"]);
    assert_eq!(blocks(&gaps), (false, false));
    assert!(gaps[0]
        .next_step
        .contains("it gives the changes a write role of their own"));
    for details in [
        json!({}),
        json!({ "cloudProvider": "aws", "awsWriteRoleArn": "arn:aws:iam::123456789012:role/fix" }),
        json!({ "cloudProvider": "aws", "settingsProblem": "The write role is not an ARN." }),
    ] {
        assert!(of(details.clone()).is_empty(), "{details}");
    }
}
