use super::*;
use crate::auto_remediation::resource_type::AiResourceType;
use crate::auto_remediation::target_access::{ClusterExecutorSummary, GapBlocks};
use crate::command_reach::CommandReach;
use crate::run_shared::RunShared;
use serde::Deserialize;

type Tested = Result<(), Box<dyn std::error::Error>>;

/// One case `ClusterAccessContext` and `ResourceAccessContext` of Node's server at `9d77202ce4e`
/// were given, and the texts they answered.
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
                code: if gap.code == "ai_agent_not_connected" {
                    AGENT_MISSING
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

/// Its agent is for the fixes of a cloud account: an investigation reads one through its
/// connection, so that is what the operator is told to set up.
#[test]
fn a_cloud_account_no_connection_reads_is_said_to_need_one() -> Tested {
    let gap = |code, title: &str, next_step: &str, blocks| AiAccessGap {
        code,
        title: title.to_string(),
        description: String::new(),
        next_step: next_step.to_string(),
        blocks,
    };
    let target = Target {
        kind: Some("AwsAccount".to_string()),
        id: Uuid::nil(),
        name: "production".to_string(),
        runner: None,
        is_ready: false,
        fixes: "Disabled".to_string(),
        can_fix: false,
        gaps: Vec::new(),
    };
    let account = ResourceAiAccessStatus {
        gaps: vec![
            gap(
                AGENT_MISSING,
                "AWS AI agent is not connected",
                "Install it.",
                GapBlocks::Remediation,
            ),
            gap(
                "cloud_connection_missing",
                "No cloud connection reads this AWS account",
                "Connect it.",
                GapBlocks::Investigation,
            ),
        ],
        ..target.resource()?
    };
    let told = of_resources(&[account]).ok_or("nothing is told of it")?;
    for text in [&told.section, &told.instructions] {
        assert!(text.contains("o cloud connection reads"), "{text}");
        assert!(!text.contains("nstall it"), "{text}");
        assert!(!text.contains("should install"), "{text}");
    }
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
            assert_eq!(
                reach.type_of_resource(resource.id).ok(),
                (resource.is_ready).then_some(resource.kind.as_deref().unwrap_or_default())
            );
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
