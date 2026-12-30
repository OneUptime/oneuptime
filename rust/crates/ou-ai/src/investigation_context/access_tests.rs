use super::*;
use crate::auto_remediation::resource_type::AiResourceType;
use crate::auto_remediation::target_access::{ClusterExecutorSummary, GapBlocks};
use crate::command_reach::CommandReach;
use crate::run_shared::RunShared;
use serde::Deserialize;

type Tested = Result<(), Box<dyn std::error::Error>>;

/// One case `ClusterAccessContext` and `ResourceAccessContext` of Node's server at `9d77202ce4e`
/// were given, and the texts they answered. None has a cloud account: of these Node said that an
/// agent reads them, and none does.
#[derive(Debug, Deserialize)]
struct Asked {
    name: String,
    clusters: Vec<Target>,
    resources: Vec<Target>,
    context: String,
    instructions: Vec<String>,
}

/// A cluster, or a resource of `type`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Target {
    #[serde(rename = "type")]
    kind: Option<String>,
    id: Uuid,
    name: String,
    /// What runs kubectl: `ai_agent` or `runner`.
    runner: Option<String>,
    is_ready: bool,
    fixes: String,
    can_fix: bool,
    gaps: Vec<Gap>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Gap {
    code: String,
    title: String,
    next_step: String,
    blocks: String,
}

impl Target {
    fn gaps(&self) -> Vec<AiAccessGap> {
        self.gaps
            .iter()
            .map(|gap| AiAccessGap {
                code: if gap.code == AGENT_NOT_CONNECTED {
                    AGENT_NOT_CONNECTED
                } else {
                    "another"
                },
                title: gap.title.clone(),
                description: String::new(),
                next_step: gap.next_step.clone(),
                blocks: match gap.blocks.as_str() {
                    "investigation" => GapBlocks::Investigation,
                    "remediation" => GapBlocks::Remediation,
                    _ => GapBlocks::Both,
                },
            })
            .collect()
    }

    fn cluster(&self) -> ClusterAiAccessStatus {
        ClusterAiAccessStatus {
            cluster_id: self.id,
            cluster_name: self.name.clone(),
            cluster_identifier: self.name.clone(),
            runner: self.runner.as_ref().map(|kind| ClusterExecutorSummary {
                id: Uuid::nil(),
                name: "kubernetes-agent".to_string(),
                is_online: true,
                is_legacy_runner: kind == "runner",
                takes_ai_commands: true,
                is_in_its_cluster: true,
                posture: None,
                last_alive_at: None,
            }),
            kubectl_allowlist: Vec::new(),
            is_investigation_enabled: true,
            remediation_mode: TargetRemediationMode::parse(Some(&self.fixes)),
            gaps: self.gaps(),
            is_investigation_ready: self.is_ready,
            is_remediation_ready: self.can_fix,
        }
    }

    fn resource(&self) -> Result<ResourceAiAccessStatus, String> {
        let kind = self.kind.as_deref().unwrap_or_default();
        Ok(ResourceAiAccessStatus {
            resource_type: AiResourceType::from_value(kind)
                .ok_or_else(|| format!("no resource is of type {kind}"))?,
            resource_id: self.id,
            resource_name: self.name.clone(),
            is_ai_investigation_enabled: true,
            ai_remediation_mode: TargetRemediationMode::parse(Some(&self.fixes)),
            ai_command_allowlist: Vec::new(),
            agent: None,
            gaps: self.gaps(),
            is_investigation_ready: self.is_ready,
            is_remediation_ready: self.can_fix,
        })
    }
}

fn asked() -> serde_json::Result<Vec<Asked>> {
    serde_json::from_str(include_str!("../fixtures/node_investigation_access.json"))
}

impl Asked {
    fn clusters(&self) -> Vec<ClusterAiAccessStatus> {
        self.clusters.iter().map(Target::cluster).collect()
    }

    fn resources(&self) -> Result<Vec<ResourceAiAccessStatus>, String> {
        self.resources.iter().map(Target::resource).collect()
    }
}

#[test]
fn the_model_is_told_what_it_can_look_at_as_node_told_it() -> Tested {
    let cases = asked()?;
    assert!(cases.len() > 20);
    for case in cases {
        let told = [
            of_clusters(&case.clusters()),
            of_resources(&case.resources()?),
        ];
        let told: Vec<Access> = told.into_iter().flatten().collect();
        let sections: Vec<&str> = told.iter().map(|it| it.section.trim_start()).collect();
        assert_eq!(
            sections.join("\n"),
            case.context.trim_start(),
            "{}",
            case.name
        );
        let instructions: Vec<String> = told.into_iter().map(|it| it.instructions).collect();
        assert_eq!(instructions, case.instructions, "{}", case.name);
    }
    Ok(())
}

/// A cloud account that is read live, or that no connection reads. Its agent, which is for the
/// fixes alone, is not there.
fn account(kind: AiResourceType, is_read: bool) -> ResourceAiAccessStatus {
    let gap = |code, title: String, next_step: &str, blocks| AiAccessGap {
        code,
        title,
        description: String::new(),
        next_step: next_step.to_string(),
        blocks,
    };
    let mut gaps = vec![gap(
        AGENT_NOT_CONNECTED,
        "No Cloud AI agent is connected".to_string(),
        "Install it.",
        GapBlocks::Remediation,
    )];
    if !is_read {
        gaps.push(gap(
            CONNECTION_MISSING,
            format!("No cloud connection reads this {}", kind.noun()),
            "Connect it under Cloud → Connect.",
            GapBlocks::Investigation,
        ));
    }
    ResourceAiAccessStatus {
        resource_type: kind,
        resource_id: Uuid::nil(),
        resource_name: "production".to_string(),
        is_ai_investigation_enabled: true,
        ai_remediation_mode: TargetRemediationMode::RequireApproval,
        ai_command_allowlist: Vec::new(),
        agent: None,
        gaps,
        is_investigation_ready: is_read,
        is_remediation_ready: false,
    }
}

/// An investigation reads a connected account live on the server: nothing it is told asks for an
/// agent, so its report does not either.
#[test]
fn a_connected_cloud_account_is_read_live_and_asks_for_no_agent() -> Tested {
    for (kind, name) in [
        (AiResourceType::AwsAccount, "AWS account"),
        (AiResourceType::AzureSubscription, "Azure subscription"),
        (AiResourceType::GoogleCloudProject, "Google Cloud project"),
    ] {
        let told = of_resources(&[account(kind, true)]).ok_or("nothing is told of it")?;
        assert_eq!(told.section, format!("\n\n# Infrastructure access\n- {name} \"production\" (resourceId: {}): LIVE READ access via run_infrastructure_command, through its read-only cloud connection and without an agent (programs: cloud). Remediation: requires approval, but not ready.", Uuid::nil()));
        let account =
            format!("cloud account(s) OneUptime AI can read live: {name} \"production\".");
        assert!(
            told.instructions.contains(&account),
            "{}",
            told.instructions
        );
        for asks in [
            "Install",
            "install",
            "no AI agent connected",
            "not responding",
        ] {
            assert!(
                !told.instructions.contains(asks),
                "{asks}: {}",
                told.instructions
            );
        }
        assert!(told
            .instructions
            .contains("Add a section **Infrastructure access**"));
    }
    Ok(())
}

/// What an account lacks that no connection reads is the connection: that is what the operator is
/// told to set up, beside the agent of a host.
#[test]
fn a_cloud_account_no_connection_reads_is_said_to_need_one() -> Tested {
    let account = account(AiResourceType::AwsAccount, false);
    let told = of_resources(std::slice::from_ref(&account)).ok_or("nothing is told of it")?;
    assert!(told.section.ends_with("NO direct access — No cloud connection reads this AWS account. Connect it under Cloud → Connect. Investigate with OneUptime telemetry only."), "{}", told.section);
    assert!(told.instructions.contains("AWS account \"production\" (no cloud connection reads this AWS account — the operator should connect it under Cloud → Connect)"), "{}", told.instructions);
    for text in [&told.section, &told.instructions] {
        assert!(!text.contains("nstall"), "{text}");
    }

    let host = ResourceAiAccessStatus {
        resource_type: AiResourceType::Host,
        resource_name: "db".to_string(),
        gaps: Vec::new(),
        is_investigation_ready: true,
        ..account.clone()
    };
    let both = of_resources(&[account, host]).ok_or("nothing is told of them")?;
    assert!(both
        .instructions
        .contains("through their AI agents: Host \"db\"."));
    assert!(both.instructions.contains("a cloud account needs its read-only connection for this, under Cloud → Connect, and no agent"));
    Ok(())
}

/// A tool that could only fail is not offered, and nothing is where nothing is linked.
#[test]
fn a_run_is_offered_only_the_commands_it_can_give() -> Tested {
    for case in asked()? {
        let reach = CommandReach::new(case.clusters(), case.resources()?);
        let is_ready = |targets: &[Target]| targets.iter().any(|target| target.is_ready);
        let (cluster, resource) = (is_ready(&case.clusters), is_ready(&case.resources));
        let tools = reach.tools();
        for (tool, is_offered) in [
            ("run_kubectl", cluster),
            ("run_infrastructure_command", resource),
            ("list_command_targets", cluster || resource),
        ] {
            assert_eq!(tools.contains(&tool), is_offered, "{tool}: {}", case.name);
        }
        for cluster in &case.clusters {
            assert_eq!(reach.check_cluster(cluster.id).is_ok(), cluster.is_ready);
        }
        for resource in &case.resources {
            let known = reach.type_of_resource(resource.id);
            assert_eq!(known.is_ok(), resource.is_ready);
        }
        let named = case.clusters.iter().chain(&case.resources);
        let ready = named.filter(|target| target.is_ready).count();
        assert_eq!(
            reach.targets(&RunShared::default()).1,
            ready,
            "{}",
            case.name
        );
    }
    let nothing = CommandReach::default();
    assert!(nothing.tools().is_empty());
    assert!(nothing.check_cluster(Uuid::nil()).is_err());
    assert!(nothing.type_of_resource(Uuid::nil()).is_err());
    Ok(())
}
