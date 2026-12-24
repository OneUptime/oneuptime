//! Viewer-scoped infrastructure command access for personal Ask AI conversations
//! (Node's `ChatInfrastructureAccess.ts:buildForPage`, `A4-T8-08`).
//!
//! Resolves the Kubernetes clusters and infrastructure resources associated with a personal
//! Ask AI conversation's [`PageContext`] (`Resource`, `Incident`, or `Alert`), filters them
//! strictly to records the signed-in viewer may read through [`PgService`], attaches
//! `list_command_targets`, `run_kubectl`, and `run_infrastructure_command` when ready targets
//! exist, and builds concise prompt guidance (including `# Infrastructure out of view` when
//! linked infrastructure is hidden from the viewer).

use std::collections::{HashMap, HashSet};

use ou_db_pg::metadata::find_table;
use ou_db_pg::{InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::auto_remediation::resource_type::AiResourceType;
use crate::auto_remediation::suggestion::Subject;
use crate::auto_remediation::target_access::{
    get_cloud_accounts_of_resources, get_cluster_statuses_for_subject,
    get_resource_statuses_for_subject, get_status_for_cluster, get_status_for_resource,
    ClusterAiAccessStatus, ResourceAiAccessStatus,
};
use crate::run_shared::READ_ON_IN_OUTPUTS;
use crate::toolbox::ai_resource_type_table;

use super::page_context::PageContext;

/// Heading of the prompt section added for personal conversations with page infrastructure
/// (`PAGE_INFRASTRUCTURE_SECTION_HEADING`).
pub const PAGE_INFRASTRUCTURE_SECTION_HEADING: &str = "# Commands on infrastructure";

/// Heading when viewable infrastructure has no ready agent (`WITHOUT_ACCESS_SECTION_HEADING`).
pub const WITHOUT_ACCESS_SECTION_HEADING: &str = "# What would let you run commands";

/// Section added when linked infrastructure was withheld from the viewer
/// (`INFRASTRUCTURE_OUT_OF_VIEW_SECTION`).
pub const INFRASTRUCTURE_OUT_OF_VIEW_SECTION: &str = concat!(
    "# Infrastructure out of view\n",
    "Some of the infrastructure linked to this conversation is left out of it because the person asking may not view it in OneUptime, so you cannot run commands on it for them. If they ask about it, tell them so, and that someone who may view it can ask instead."
);

/// Cloud resource details when Ask AI was opened on a `CloudResource` page (`PageCloudResource`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageCloudResource {
    pub name: String,
    pub provider_resource_id: String,
}

/// Resolved viewer-scoped infrastructure command access for a personal Ask AI turn.
#[derive(Debug, Clone, Default)]
pub struct PageInfrastructureAccess {
    /// Whether at least one viewable linked Kubernetes cluster is ready for `run_kubectl`.
    pub has_cluster_access: bool,
    /// Whether at least one viewable linked infrastructure resource is ready for
    /// `run_infrastructure_command`.
    pub has_infrastructure_access: bool,
    /// Whether any linked cluster or resource was omitted because the viewer cannot read it.
    pub some_out_of_view: bool,
    /// Additional system prompt instructions describing reachable infrastructure or gaps.
    pub instructions: Option<String>,
}

/// Attaches viewer-scoped read-only infrastructure command tools (`list_command_targets`,
/// `run_kubectl`, `run_infrastructure_command`) to `offered_tools` without duplicates.
pub fn attach_page_infrastructure_tools(
    offered_tools: &mut Vec<String>,
    access: &PageInfrastructureAccess,
) {
    let mut push_unique = |name: &str| {
        if !offered_tools.iter().any(|existing| existing == name) {
            offered_tools.push(name.to_string());
        }
    };
    if access.has_cluster_access || access.has_infrastructure_access {
        push_unique("list_command_targets");
    }
    if access.has_cluster_access {
        push_unique("run_kubectl");
    }
    if access.has_infrastructure_access {
        push_unique("run_infrastructure_command");
    }
}

/// Builds the prompt instructions section for personal conversations (`buildForPage`).
pub fn build_page_infrastructure_instructions(
    viewable_clusters: &[ClusterAiAccessStatus],
    viewable_resources: &[ResourceAiAccessStatus],
    cloud_resource: Option<&PageCloudResource>,
    some_out_of_view: bool,
) -> Option<String> {
    let ready_clusters: Vec<&ClusterAiAccessStatus> = viewable_clusters
        .iter()
        .filter(|c| c.is_investigation_ready)
        .collect();
    let ready_resources: Vec<&ResourceAiAccessStatus> = viewable_resources
        .iter()
        .filter(|r| r.is_investigation_ready)
        .collect();
    let not_ready_clusters: Vec<&ClusterAiAccessStatus> = viewable_clusters
        .iter()
        .filter(|c| !c.is_investigation_ready)
        .collect();
    let not_ready_resources: Vec<&ResourceAiAccessStatus> = viewable_resources
        .iter()
        .filter(|r| !r.is_investigation_ready)
        .collect();

    if ready_clusters.is_empty()
        && ready_resources.is_empty()
        && not_ready_clusters.is_empty()
        && not_ready_resources.is_empty()
        && !some_out_of_view
    {
        return None;
    }

    let mut sections = Vec::new();

    if !ready_clusters.is_empty() || !ready_resources.is_empty() {
        let mut lines = vec![PAGE_INFRASTRUCTURE_SECTION_HEADING.to_string()];
        if !ready_clusters.is_empty() {
            let names: Vec<&str> = ready_clusters
                .iter()
                .map(|c| c.cluster_name.as_str())
                .collect();
            lines.push(format!(
                "- You can run read-only kubectl commands on {} using `run_kubectl` (discover targets with `list_command_targets`).",
                names.join(", ")
            ));
        }
        if !ready_resources.is_empty() {
            let names: Vec<String> = ready_resources
                .iter()
                .map(|r| format!("{} ({})", r.resource_name, r.resource_type.as_str()))
                .collect();
            lines.push(format!(
                "- You can run read-only diagnostic commands on {} using `run_infrastructure_command` (discover targets with `list_command_targets`).",
                names.join(", ")
            ));
        }
        if let Some(cloud) = cloud_resource {
            lines.push(format!(
                "- This page is about the cloud resource {:?}, {} in its account's inventory. Use `run_infrastructure_command` with that id on its account.",
                cloud.name, cloud.provider_resource_id
            ));
        }
        lines.push(READ_ON_IN_OUTPUTS.to_string());
        lines.push(
            "- Commands here are strictly read-only. Never claim you modified infrastructure through a command tool."
                .to_string(),
        );
        sections.push(lines.join("\n"));
    }

    if !not_ready_clusters.is_empty() || !not_ready_resources.is_empty() {
        let mut lines = vec![WITHOUT_ACCESS_SECTION_HEADING.to_string()];
        for c in &not_ready_clusters {
            let reason = c
                .gaps
                .iter()
                .find(|g| g.blocks_investigation())
                .map(|g| g.title.as_str())
                .unwrap_or("cluster is not ready for kubectl commands");
            lines.push(format!(
                "- Kubernetes cluster \"{}\": {reason}.",
                c.cluster_name
            ));
        }
        for r in &not_ready_resources {
            let reason = r
                .gaps
                .iter()
                .find(|g| g.blocks_investigation())
                .map(|g| g.title.as_str())
                .unwrap_or("resource AI agent is not ready for commands");
            lines.push(format!(
                "- {} \"{}\": {reason}.",
                r.resource_type.as_str(),
                r.resource_name
            ));
        }
        sections.push(lines.join("\n"));
    }

    if some_out_of_view {
        sections.push(INFRASTRUCTURE_OUT_OF_VIEW_SECTION.to_string());
    }

    Some(sections.join("\n\n"))
}

/// Checks which IDs in `ids` the viewer may read on `table_name` via `PgService`.
/// Fails closed to an empty set on authorization or DB error.
async fn viewer_readable_ids(
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
    table_name: &str,
    ids: &[Uuid],
) -> HashSet<Uuid> {
    if ids.is_empty() {
        return HashSet::new();
    }
    let Some(table) = find_table(table_name) else {
        return HashSet::new();
    };
    let mut pinned = props.clone();
    pinned.tenant_id = Some(project_id.to_string());
    pinned.is_multi_tenant_request = false;
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    let mut query = Map::new();
    query.insert(
        "_id".to_string(),
        json!({
            "_type": "Includes",
            "value": ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
        }),
    );
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    match service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            u32::try_from(ids.len()).unwrap_or(100),
            &pinned,
            false,
        )
        .await
    {
        Ok(found) => found
            .rows
            .into_iter()
            .filter_map(|row| {
                row.get("_id")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok())
            })
            .collect(),
        Err(_) => HashSet::new(),
    }
}

/// Resolves the cloud account(s) owning a `CloudResource` after confirming viewer read access.
async fn cloud_resource_page_statuses(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
    cloud_resource_id: Uuid,
) -> (Vec<ResourceAiAccessStatus>, Option<PageCloudResource>) {
    let Some(table) = find_table("CloudResource") else {
        return (Vec::new(), None);
    };
    let mut pinned = props.clone();
    pinned.tenant_id = Some(project_id.to_string());
    pinned.is_multi_tenant_request = false;
    let mut select = Map::new();
    for col in ["_id", "name", "providerResourceId"] {
        select.insert(col.to_string(), Value::Bool(true));
    }
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(cloud_resource_id.to_string()));
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    let row = match service
        .find_by(table, query, Some(&select), None, 0, 1, &pinned, false)
        .await
    {
        Ok(found) => match found.rows.into_iter().next() {
            Some(row) => row,
            None => return (Vec::new(), None),
        },
        Err(_) => return (Vec::new(), None),
    };
    let Some(provider_resource_id) = row
        .get("providerResourceId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
    else {
        return (Vec::new(), None);
    };
    let name = row
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&provider_resource_id)
        .to_string();

    let accounts = get_cloud_accounts_of_resources(pool, project_id, &[cloud_resource_id])
        .await
        .unwrap_or_default();
    let mut resources = Vec::new();
    for (rt, ids) in accounts {
        for account_id in ids {
            if let Ok(Some(status)) =
                get_status_for_resource(pool, project_id, rt, account_id, None).await
            {
                resources.push(status);
            }
        }
    }
    if resources.is_empty() {
        return (Vec::new(), None);
    }
    (
        resources,
        Some(PageCloudResource {
            name,
            provider_resource_id,
        }),
    )
}

/// Resolves viewer-scoped page infrastructure command access for a personal Ask AI conversation
/// (`ChatInfrastructureAccess.buildForPage`, `A4-T8-08`).
pub(crate) async fn resolve_page_infrastructure(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
    page_context: &PageContext,
) -> PageInfrastructureAccess {
    let Some(entity_id) = page_context
        .entity_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
    else {
        return PageInfrastructureAccess::default();
    };

    let (raw_clusters, raw_resources, cloud_resource) = match page_context.kind.as_str() {
        "Resource" => match page_context.resource_type.as_deref() {
            Some("KubernetesCluster") => {
                let cluster = get_status_for_cluster(pool, project_id, entity_id, None)
                    .await
                    .ok()
                    .flatten();
                (cluster.into_iter().collect::<Vec<_>>(), Vec::new(), None)
            }
            Some("CloudResource") => {
                let (resources, cloud) =
                    cloud_resource_page_statuses(pool, service, project_id, props, entity_id).await;
                (Vec::new(), resources, cloud)
            }
            Some(rt_str) => match AiResourceType::from_value(rt_str) {
                Some(rt) => {
                    let res = get_status_for_resource(pool, project_id, rt, entity_id, None)
                        .await
                        .ok()
                        .flatten();
                    (Vec::new(), res.into_iter().collect::<Vec<_>>(), None)
                }
                None => return PageInfrastructureAccess::default(),
            },
            None => return PageInfrastructureAccess::default(),
        },
        "Incident" | "Alert" => {
            // Verify viewer may read the Incident/Alert before reading any linked infrastructure.
            let table_name = if page_context.kind == "Incident" {
                "Incident"
            } else {
                "Alert"
            };
            let readable =
                viewer_readable_ids(service, project_id, props, table_name, &[entity_id]).await;
            if !readable.contains(&entity_id) {
                return PageInfrastructureAccess::default();
            }
            let subject = if page_context.kind == "Incident" {
                Subject::Incident(entity_id)
            } else {
                Subject::Alert(entity_id)
            };
            let clusters = get_cluster_statuses_for_subject(pool, project_id, subject, None)
                .await
                .unwrap_or_else(|error| {
                    tracing::error!(
                        %project_id,
                        %entity_id,
                        "AI: could not resolve clusters for Ask AI page context: {error}"
                    );
                    Vec::new()
                });
            let resources = get_resource_statuses_for_subject(pool, project_id, subject, None)
                .await
                .unwrap_or_else(|error| {
                    tracing::error!(
                        %project_id,
                        %entity_id,
                        "AI: could not resolve resources for Ask AI page context: {error}"
                    );
                    Vec::new()
                });
            (clusters, resources, None)
        }
        _ => return PageInfrastructureAccess::default(),
    };

    let total_count = raw_clusters.len() + raw_resources.len();
    if total_count == 0 {
        return PageInfrastructureAccess::default();
    }

    // Filter clusters strictly to those the viewer may read.
    let cluster_ids: Vec<Uuid> = raw_clusters.iter().map(|c| c.cluster_id).collect();
    let readable_clusters = viewer_readable_ids(
        service,
        project_id,
        props,
        "KubernetesCluster",
        &cluster_ids,
    )
    .await;
    let viewable_clusters: Vec<ClusterAiAccessStatus> = raw_clusters
        .into_iter()
        .filter(|c| readable_clusters.contains(&c.cluster_id))
        .collect();

    // Filter resources strictly by their respective table permissions.
    let mut ids_by_table: HashMap<&'static str, Vec<Uuid>> = HashMap::new();
    for res in &raw_resources {
        if let Some(table) = ai_resource_type_table(res.resource_type.as_str()) {
            ids_by_table.entry(table).or_default().push(res.resource_id);
        }
    }
    let mut readable_resources: HashSet<Uuid> = HashSet::new();
    for (table, ids) in ids_by_table {
        readable_resources
            .extend(viewer_readable_ids(service, project_id, props, table, &ids).await);
    }
    let viewable_resources: Vec<ResourceAiAccessStatus> = raw_resources
        .into_iter()
        .filter(|r| readable_resources.contains(&r.resource_id))
        .collect();

    let viewable_count = viewable_clusters.len() + viewable_resources.len();
    let some_out_of_view = viewable_count < total_count;
    let has_cluster_access = viewable_clusters.iter().any(|c| c.is_investigation_ready);
    let has_infrastructure_access = viewable_resources.iter().any(|r| r.is_investigation_ready);
    let instructions = build_page_infrastructure_instructions(
        &viewable_clusters,
        &viewable_resources,
        cloud_resource.as_ref(),
        some_out_of_view,
    );

    PageInfrastructureAccess {
        has_cluster_access,
        has_infrastructure_access,
        some_out_of_view,
        instructions,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ou_db_pg::{PgServiceConfig, SqlxPgExecutor, UserPermission, UserTenantAccessPermission};

    use super::*;
    use crate::auto_remediation::target_access::{AiAccessGap, GapBlocks, TargetRemediationMode};

    #[test]
    fn attach_page_infrastructure_tools_adds_only_ready_tools_without_duplicates() {
        let mut offered = vec!["query_incidents".to_string()];
        attach_page_infrastructure_tools(&mut offered, &PageInfrastructureAccess::default());
        assert_eq!(offered, vec!["query_incidents".to_string()]);

        let cluster_only = PageInfrastructureAccess {
            has_cluster_access: true,
            has_infrastructure_access: false,
            some_out_of_view: false,
            instructions: None,
        };
        attach_page_infrastructure_tools(&mut offered, &cluster_only);
        assert_eq!(
            offered,
            vec!["query_incidents", "list_command_targets", "run_kubectl"]
        );

        let both = PageInfrastructureAccess {
            has_cluster_access: true,
            has_infrastructure_access: true,
            some_out_of_view: true,
            instructions: None,
        };
        attach_page_infrastructure_tools(&mut offered, &both);
        assert_eq!(
            offered,
            vec![
                "query_incidents",
                "list_command_targets",
                "run_kubectl",
                "run_infrastructure_command",
            ]
        );
    }

    #[test]
    fn build_page_infrastructure_instructions_renders_ready_not_ready_and_out_of_view(
    ) -> Result<(), String> {
        assert!(build_page_infrastructure_instructions(&[], &[], None, false).is_none());

        let ready_cluster = ClusterAiAccessStatus {
            cluster_id: Uuid::from_u128(1),
            cluster_name: "prod-eks".to_string(),
            cluster_identifier: "prod-eks".to_string(),
            runner: None,
            kubectl_allowlist: Vec::new(),
            is_investigation_enabled: true,
            remediation_mode: TargetRemediationMode::Disabled,
            gaps: Vec::new(),
            is_investigation_ready: true,
            is_remediation_ready: false,
        };
        let offline_cluster = ClusterAiAccessStatus {
            cluster_id: Uuid::from_u128(2),
            cluster_name: "staging-eks".to_string(),
            cluster_identifier: "staging-eks".to_string(),
            runner: None,
            kubectl_allowlist: Vec::new(),
            is_investigation_enabled: true,
            remediation_mode: TargetRemediationMode::Disabled,
            gaps: vec![AiAccessGap {
                code: "runner_offline",
                title: "Kubernetes AI agent is disconnected".to_string(),
                description: "Offline".to_string(),
                next_step: "Reconnect".to_string(),
                blocks: GapBlocks::Both,
            }],
            is_investigation_ready: false,
            is_remediation_ready: false,
        };
        let ready_host = ResourceAiAccessStatus {
            resource_type: AiResourceType::Host,
            resource_id: Uuid::from_u128(3),
            resource_name: "app-node-1".to_string(),
            agent: None,
            is_ai_investigation_enabled: true,
            ai_remediation_mode: TargetRemediationMode::Disabled,
            ai_command_allowlist: Vec::new(),
            gaps: Vec::new(),
            is_investigation_ready: true,
            is_remediation_ready: false,
        };
        let offline_host = ResourceAiAccessStatus {
            resource_type: AiResourceType::DockerHost,
            resource_id: Uuid::from_u128(4),
            resource_name: "docker-node-2".to_string(),
            agent: None,
            is_ai_investigation_enabled: true,
            ai_remediation_mode: TargetRemediationMode::Disabled,
            ai_command_allowlist: Vec::new(),
            gaps: vec![AiAccessGap {
                code: "agent_offline",
                title: "Docker host agent is disconnected".to_string(),
                description: "Offline".to_string(),
                next_step: "Reconnect".to_string(),
                blocks: GapBlocks::Both,
            }],
            is_investigation_ready: false,
            is_remediation_ready: false,
        };
        let cloud = PageCloudResource {
            name: "payments-db".to_string(),
            provider_resource_id: "arn:aws:rds:us-east-1:123:db:payments".to_string(),
        };
        let rendered = build_page_infrastructure_instructions(
            &[ready_cluster, offline_cluster],
            &[ready_host, offline_host],
            Some(&cloud),
            true,
        )
        .ok_or_else(|| "instructions expected".to_string())?;
        assert!(rendered.contains(PAGE_INFRASTRUCTURE_SECTION_HEADING));
        assert!(rendered.contains("prod-eks"));
        assert!(rendered.contains("run_kubectl"));
        assert!(rendered.contains("app-node-1 (Host)"));
        assert!(rendered.contains("run_infrastructure_command"));
        assert!(rendered.contains("payments-db"));
        assert!(rendered.contains(WITHOUT_ACCESS_SECTION_HEADING));
        assert!(rendered.contains("staging-eks"));
        assert!(rendered.contains("Kubernetes AI agent is disconnected"));
        assert!(rendered.contains("DockerHost \"docker-node-2\""));
        assert!(rendered.contains(INFRASTRUCTURE_OUT_OF_VIEW_SECTION));
        Ok(())
    }

    #[tokio::test]
    async fn resolve_page_infrastructure_covers_host_cloud_resource_alert_and_fallbacks(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project_id = Uuid::new_v4();
        let owner_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
               VALUES ($1, 1, 'Infra Page Proj', $2, TRUE)"#,
        )
        .bind(project_id)
        .bind(format!("infra-page-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
               VALUES ($1, 1, $2, 'Owner', $3)"#,
        )
        .bind(owner_id)
        .bind(format!("owner-{}@example.test", owner_id.simple()))
        .bind(format!("owner-{}", owner_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType", "isGlobalLlm")
               VALUES ($1, 1, $2, 'OpenAI', 'openai', 'OpenAI', FALSE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .execute(&pool)
        .await?;

        let host_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "aiRemediationMode", "isAiInvestigationEnabled")
               VALUES ($1, 1, $2, 'prod-host-1', 'prod-host-1', 'prod-host-1', 'Disabled', TRUE)"#,
        )
        .bind(host_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ResourceAiAgent" ("_id", "version", "projectId", "resourceType", "resourceId", "resourceIdentifier", "connectionStatus", "lastAliveAt", "posture")
               VALUES ($1, 1, $2, 'Host', $3, 'prod-host-1', 'connected', NOW(), '{"reachable":true,"allowWrites":false}'::jsonb)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(host_id)
        .execute(&pool)
        .await?;

        let aws_id = Uuid::new_v4();
        let cr_id = Uuid::new_v4();
        let cr_no_acct = Uuid::new_v4();
        // An investigation reads a cloud account through its connection.
        let connection_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets")
               VALUES ($1, 1, $2, 'AWS Prod', 'aws', '')"#,
        )
        .bind(connection_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider", "accountId", "environment", "aiRemediationMode", "isAiInvestigationEnabled", "isAiLogReadEnabled", "cloudConnectionId")
               VALUES ($1, 1, $2, 'AWS Prod', 'aws', '999888777666', 'Production', 'Disabled', TRUE, TRUE, $3)"#,
        )
        .bind(aws_id)
        .bind(project_id)
        .bind(connection_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ResourceAiAgent" ("_id", "version", "projectId", "resourceType", "resourceId", "resourceIdentifier", "connectionStatus", "lastAliveAt", "posture")
               VALUES ($1, 1, $2, 'AwsAccount', $3, '999888777666', 'connected', NOW(), '{"reachable":true,"allowWrites":false}'::jsonb)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(aws_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudResource" ("_id", "version", "projectId", "name", "slug", "resourceIdentifier", "providerResourceId", "cloudResourceKind", "cloudProvider", "cloudAccountId", "cloudRegion", "cloudResourceType")
               VALUES ($1, 1, $2, 'checkout-ecs', 'checkout-ecs', 'arn:aws:ecs:us-east-1:999888777666:service/checkout', 'arn:aws:ecs:us-east-1:999888777666:service/checkout', 'resource', 'aws', '999888777666', 'us-east-1', 'ecs-service')"#,
        )
        .bind(cr_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudResource" ("_id", "version", "projectId", "name", "slug", "resourceIdentifier", "providerResourceId", "cloudResourceKind", "cloudProvider", "cloudAccountId", "cloudRegion", "cloudResourceType")
               VALUES ($1, 1, $2, 'orphan-ecs', 'orphan-ecs', 'arn:orphan', '', 'resource', 'aws', '000000000000', 'us-east-1', 'ecs-service')"#,
        )
        .bind(cr_no_acct)
        .bind(project_id)
        .execute(&pool)
        .await?;

        let alert_state_id = Uuid::new_v4();
        let alert_sev_id = Uuid::new_v4();
        let alert_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState")
               VALUES ($1, 1, $2, 'Triggered', '#dc2626', 1, TRUE)"#,
        )
        .bind(alert_state_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2, 'Critical', 'crit', '#dc2626', 1)"#,
        )
        .bind(alert_sev_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId")
               VALUES ($1, 1, $2, 'High CPU', $3, $4)"#,
        )
        .bind(alert_id)
        .bind(project_id)
        .bind(alert_state_id)
        .bind(alert_sev_id)
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "AlertHost" ("alertId", "hostId") VALUES ($1, $2)"#)
            .bind(alert_id)
            .bind(host_id)
            .execute(&pool)
            .await?;

        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let mut owner_props =
            InteractionProps::for_user(owner_id.to_string(), Some(project_id.to_string()));
        owner_props.user_tenant_access_permission.insert(
            project_id.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );
        let no_access_props =
            InteractionProps::for_user(Uuid::new_v4().to_string(), Some(project_id.to_string()));

        let mk_ctx = |kind: &str, entity_id: Option<String>, rt: Option<&str>| PageContext {
            kind: kind.to_string(),
            entity_id,
            entity_title: None,
            resource_type: rt.map(str::to_string),
            subresource: None,
            page: None,
        };

        // 1. Host resource page -> ready infrastructure access.
        let host_access = resolve_page_infrastructure(
            &pool,
            &service,
            project_id,
            &owner_props,
            &mk_ctx("Resource", Some(host_id.to_string()), Some("Host")),
        )
        .await;
        assert!(host_access.has_infrastructure_access);
        assert!(!host_access.has_cluster_access);
        assert!(host_access
            .instructions
            .as_deref()
            .unwrap_or("")
            .contains("prod-host-1"));

        // 2. CloudResource page -> resolves AwsAccount and includes cloud resource note.
        let cr_access = resolve_page_infrastructure(
            &pool,
            &service,
            project_id,
            &owner_props,
            &mk_ctx("Resource", Some(cr_id.to_string()), Some("CloudResource")),
        )
        .await;
        assert!(cr_access.has_infrastructure_access);
        assert!(cr_access
            .instructions
            .as_deref()
            .unwrap_or("")
            .contains("checkout-ecs"));

        // 3. CloudResource without providerResourceId or unreadable -> default empty access.
        let cr_empty = resolve_page_infrastructure(
            &pool,
            &service,
            project_id,
            &owner_props,
            &mk_ctx(
                "Resource",
                Some(cr_no_acct.to_string()),
                Some("CloudResource"),
            ),
        )
        .await;
        assert!(!cr_empty.has_infrastructure_access);
        let cr_denied = resolve_page_infrastructure(
            &pool,
            &service,
            project_id,
            &no_access_props,
            &mk_ctx("Resource", Some(cr_id.to_string()), Some("CloudResource")),
        )
        .await;
        assert!(!cr_denied.has_infrastructure_access);

        // 4. Alert page -> readable sees linked Host; unreadable gets empty default.
        let alert_access = resolve_page_infrastructure(
            &pool,
            &service,
            project_id,
            &owner_props,
            &mk_ctx("Alert", Some(alert_id.to_string()), None),
        )
        .await;
        assert!(alert_access.has_infrastructure_access);
        let alert_denied = resolve_page_infrastructure(
            &pool,
            &service,
            project_id,
            &no_access_props,
            &mk_ctx("Alert", Some(alert_id.to_string()), None),
        )
        .await;
        assert!(!alert_denied.has_infrastructure_access);

        // 5. Edge cases: unknown resourceType, None resourceType, non-entity kind, missing entityId.
        for ctx in [
            mk_ctx("Resource", Some(host_id.to_string()), Some("StorageArray")),
            mk_ctx("Resource", Some(host_id.to_string()), None),
            mk_ctx("Home", Some(host_id.to_string()), None),
            mk_ctx("Resource", None, Some("Host")),
        ] {
            let empty =
                resolve_page_infrastructure(&pool, &service, project_id, &owner_props, &ctx).await;
            assert!(!empty.has_cluster_access && !empty.has_infrastructure_access);
            assert!(empty.instructions.is_none());
        }
        assert!(
            viewer_readable_ids(&service, project_id, &owner_props, "Host", &[])
                .await
                .is_empty()
        );
        assert!(viewer_readable_ids(
            &service,
            project_id,
            &owner_props,
            "NoSuchTable",
            &[host_id]
        )
        .await
        .is_empty());
        Ok(())
    }
}
