//! The infrastructure one turn of a chat may run read-only commands on (Node's
//! `ChatInfrastructureAccess`), and what the turn is told of it.
//!
//! A personal conversation reaches what its page is about: the resource or the Kubernetes cluster
//! on the page, a cloud resource's account, or what an incident or an alert is linked to. The
//! shared thread of an incident's or an alert's investigation reaches what that is linked to.
//! Either way the commands are the person's who asks: they reach only what that person may view,
//! and nothing is said of the rest but that some was left out.
//!
//! A cloud account is read live on this server, through its read-only connection: it needs no
//! agent. Everything else needs its AI agent.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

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
    AiAccessGap, ClusterAiAccessStatus, ResourceAiAccessStatus,
};
use crate::command_reach::CommandReach;
use crate::investigation_context::{cluster_section, describe_resource, resource_section};
use crate::run_shared::READ_ON_IN_OUTPUTS;
use crate::toolbox::ai_resource_type_table;

use super::page_context::PageContext;

/// Heading of the prompt section added for personal conversations with page infrastructure
/// (`PAGE_INFRASTRUCTURE_SECTION_HEADING`).
pub const PAGE_INFRASTRUCTURE_SECTION_HEADING: &str = "# Commands on infrastructure";

/// Heading of what would let commands reach what they do not (`WITHOUT_ACCESS_SECTION_HEADING`).
const WITHOUT_ACCESS_SECTION_HEADING: &str = "# What would let you run commands";

/// Section added when linked infrastructure was withheld from the viewer
/// (`INFRASTRUCTURE_OUT_OF_VIEW_SECTION`).
pub const INFRASTRUCTURE_OUT_OF_VIEW_SECTION: &str = concat!(
    "# Infrastructure out of view\n",
    "Some of the infrastructure linked to this conversation is left out of it because the person asking may not view it in OneUptime, so you cannot run commands on it for them. If they ask about it, tell them so, and that someone who may view it can ask instead."
);

/// The cloud resource a conversation's page is about, as its account names it
/// (`PageCloudResource`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct PageCloudResource {
    name: String,
    provider_resource_id: String,
}

/// What one turn may reach, for the person asking (`ChatInfrastructureTools`).
#[derive(Debug, Clone, Default)]
pub struct PageInfrastructureAccess {
    /// What its commands may reach.
    pub(crate) reach: Arc<CommandReach>,
    /// Whether `run_kubectl` reaches a cluster.
    pub has_cluster_access: bool,
    /// Whether `run_infrastructure_command` reaches a resource.
    pub has_infrastructure_access: bool,
    /// What the prompt says of each cluster and resource the person may view - what it offers, or
    /// why it offers nothing - and of the rest that some was left out.
    pub(crate) sections: Vec<String>,
    /// All that a personal conversation's prompt adds: how to work with it, the sections, and
    /// what would let the commands reach what they do not.
    pub instructions: Option<String>,
}

/// Offers the command tools of `access` (`list_command_targets`, `run_kubectl`,
/// `run_infrastructure_command`): none for what it does not reach.
pub(super) fn attach_page_infrastructure_tools(
    offered_tools: &mut Vec<String>,
    access: &PageInfrastructureAccess,
) {
    for tool in access.reach.tools() {
        if !offered_tools.iter().any(|offered| offered == tool) {
            offered_tools.push(tool.to_string());
        }
    }
}

/// The clusters and resources a turn is about.
#[derive(Debug, Default)]
struct Linked {
    clusters: Vec<ClusterAiAccessStatus>,
    resources: Vec<ResourceAiAccessStatus>,
    /// The cloud resource of the page: it is reached through its account.
    cloud_resource: Option<PageCloudResource>,
}

impl Linked {
    fn count(&self) -> usize {
        self.clusters.len() + self.resources.len()
    }

    /// Of these, those the person may view, and whether some were left out.
    fn into_access(self, some_out_of_view: bool) -> PageInfrastructureAccess {
        let mut sections = Vec::new();
        if !self.clusters.is_empty() {
            sections.push(cluster_section(&self.clusters).trim().to_string());
        }
        if !self.resources.is_empty() {
            sections.push(resource_section(&self.resources).trim().to_string());
        }
        if some_out_of_view {
            sections.push(INFRASTRUCTURE_OUT_OF_VIEW_SECTION.to_string());
        }
        let parts: Vec<String> = std::iter::once(self.page_instructions())
            .chain(sections.iter().cloned())
            .chain(std::iter::once(self.without_access_section()))
            .filter(|part| !part.is_empty())
            .collect();
        PageInfrastructureAccess {
            has_cluster_access: self.clusters.iter().any(|of| of.is_investigation_ready),
            has_infrastructure_access: self.resources.iter().any(|of| of.is_investigation_ready),
            sections,
            instructions: (!parts.is_empty()).then(|| parts.join("\n\n")),
            reach: Arc::new(CommandReach::new(self.clusters, self.resources)),
        }
    }

    /// How a personal conversation works with its infrastructure (`buildPageInstructions`);
    /// nothing when everything it is about is out of the person's view.
    fn page_instructions(&self) -> String {
        let mut lines: Vec<String> = Vec::new();
        let ready_clusters = self.clusters.iter().filter(|of| of.is_investigation_ready);
        let ready_resources = self.resources.iter().filter(|of| of.is_investigation_ready);
        let (clusters, resources) = (ready_clusters.count(), ready_resources.count());
        let mut ways: Vec<&str> = Vec::new();
        if resources > 0 {
            ways.push("run_infrastructure_command on the resources marked READ access below");
        }
        if clusters > 0 {
            ways.push("run_kubectl on the Kubernetes clusters marked READ access below");
        }
        if !ways.is_empty() {
            lines.push(format!("- You can run read-only commands on the infrastructure this conversation is about, the way an on-call engineer opens a terminal on it: {} (list_command_targets lists them). When the user asks you to run a command or to check something on it live (for example \"run uptime on this host\"), run the command and show what it returned, cited [C#] - never answer from telemetry instead, and never say you have no tool for it.", ways.join(", and ")));
            lines.push("- One command per call: a program followed by its arguments, never a shell line (no pipes, redirects, ;, &&, $( ) or sudo). For several commands, make several calls, and run the ones that answer the question.".to_string());
            lines.push("- These commands only read: a change (restart or stop a service, kill a process, scale, roll back, …) cannot be made with them. When the answer is a change, give the exact command and what it would change, and say that a person can run it, or that OneUptime AI applies such fixes when it remediates an incident or alert on this resource with fixes turned on. Never claim a command changed the infrastructure.".to_string());
            lines.push(READ_ON_IN_OUTPUTS.to_string());
        }
        if clusters + resources < self.count() {
            lines.push(format!("- For a resource marked NO direct access or a cluster marked NO kubectl access below, you cannot run commands on it. When the user asks for a command there, or for something only a command can answer, say so, with the reason and what would change it ({}, below), and answer what you can from OneUptime's own data. Do not bring this up otherwise, and never invent command output.", WITHOUT_ACCESS_SECTION_HEADING.trim_start_matches("# ")));
        }
        if let Some(note) = self.cloud_resource_note().filter(|_| resources > 0) {
            lines.push(note);
        }
        if lines.is_empty() {
            return String::new();
        }
        lines.insert(0, PAGE_INFRASTRUCTURE_SECTION_HEADING.to_string());
        lines.join("\n")
    }

    /// The page's cloud resource, by the id its account's commands take
    /// (`buildCloudResourcePageNote`). Only the account's agent can say what a change would do.
    fn cloud_resource_note(&self) -> Option<String> {
        let resource = self.cloud_resource.as_ref()?;
        let mut agents = self.resources.iter().filter_map(|of| of.agent.as_ref());
        let dry_run = if agents.any(|agent| agent.is_online) {
            ", and to check a fix without making it, cloud dry-run <change> with the same id: it says whether the change would run and what it would replace"
        } else {
            ""
        };
        Some(format!("- This page is about the cloud resource {}, {} in its account's inventory. For its live state, its recent events or its logs, run cloud describe, cloud recent-events or cloud read-logs with that id on its account (run_infrastructure_command){dry_run}.", json!(resource.name), resource.provider_resource_id))
    }

    /// What would let commands reach each cluster and resource they do not
    /// (`buildWithoutAccessSection`): everything that blocks them, with the step that changes it.
    fn without_access_section(&self) -> String {
        let mut lines: Vec<String> = Vec::new();
        let mut add = |what: String, gaps: &[AiAccessGap]| {
            for gap in gaps.iter().filter(|gap| gap.blocks_investigation()) {
                lines.push(format!("- {what}: {}. {}", gap.title, gap.next_step));
            }
        };
        for status in &self.clusters {
            add(format!("Cluster \"{}\"", status.cluster_name), &status.gaps);
        }
        for status in &self.resources {
            add(describe_resource(status), &status.gaps);
        }
        if lines.is_empty() {
            return String::new();
        }
        format!("{WITHOUT_ACCESS_SECTION_HEADING}\n{}", lines.join("\n"))
    }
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

/// The infrastructure `page_context` is about, for the person asking
/// (`ChatInfrastructureAccess.getStatusesForPage`, `buildTools`). Nothing for a page about none,
/// and for an incident or an alert the person may not read: a page is whatever the client sent.
/// A read that fails leaves its part out, and the turn answers from OneUptime's own data.
pub(crate) async fn resolve_page_infrastructure(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
    page_context: &PageContext,
) -> PageInfrastructureAccess {
    let entity_id = page_context.entity_id.as_deref();
    let Some(entity_id) = entity_id.and_then(|id| Uuid::parse_str(id.trim()).ok()) else {
        return PageInfrastructureAccess::default();
    };
    let linked = match (
        page_context.kind.as_str(),
        page_context.resource_type.as_deref(),
    ) {
        ("Resource", Some(resource_type)) => {
            of_resource_page(pool, service, project_id, props, resource_type, entity_id).await
        }
        ("Incident", _) => {
            of_record(
                pool,
                service,
                project_id,
                props,
                Subject::Incident(entity_id),
            )
            .await
        }
        ("Alert", _) => {
            of_record(pool, service, project_id, props, Subject::Alert(entity_id)).await
        }
        _ => Linked::default(),
    };
    let total = linked.count();
    if total == 0 {
        return PageInfrastructureAccess::default();
    }
    let viewable = viewable_by(service, project_id, props, linked).await;
    let some_out_of_view = viewable.count() < total;
    viewable.into_access(some_out_of_view)
}

/// What a resource's page is about: the resource itself, or its account of a cloud resource.
async fn of_resource_page(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
    resource_type: &str,
    entity_id: Uuid,
) -> Linked {
    match resource_type {
        "KubernetesCluster" => {
            let cluster = get_status_for_cluster(pool, project_id, entity_id, None).await;
            Linked {
                clusters: cluster.ok().flatten().into_iter().collect(),
                ..Linked::default()
            }
        }
        "CloudResource" => {
            let (resources, cloud_resource) =
                cloud_resource_page_statuses(pool, service, project_id, props, entity_id).await;
            Linked {
                resources,
                cloud_resource,
                ..Linked::default()
            }
        }
        _ => {
            let Some(kind) = AiResourceType::from_value(resource_type) else {
                return Linked::default();
            };
            let resource = get_status_for_resource(pool, project_id, kind, entity_id, None).await;
            Linked {
                resources: resource.ok().flatten().into_iter().collect(),
                ..Linked::default()
            }
        }
    }
}

/// What an incident or an alert is linked to, when the person may read it.
async fn of_record(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
    subject: Subject,
) -> Linked {
    let (table, id) = match subject {
        Subject::Incident(id) => ("Incident", id),
        Subject::Alert(id) => ("Alert", id),
    };
    let readable = viewer_readable_ids(service, project_id, props, table, &[id]).await;
    if !readable.contains(&id) {
        return Linked::default();
    }
    let unread = |what: &str, error: sqlx::Error| {
        tracing::error!(%project_id, %id, "AI: could not resolve the {what} a conversation's {table} is linked to; offering none of them: {error}");
    };
    let clusters = get_cluster_statuses_for_subject(pool, project_id, subject, None).await;
    let resources = get_resource_statuses_for_subject(pool, project_id, subject, None).await;
    Linked {
        clusters: clusters.unwrap_or_else(|error| {
            unread("clusters", error);
            Vec::new()
        }),
        resources: resources.unwrap_or_else(|error| {
            unread("resources", error);
            Vec::new()
        }),
        cloud_resource: None,
    }
}

/// Of `linked`, what the person may view (`getStatusesViewableBy`): each table by its own
/// permissions.
async fn viewable_by(
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
    mut linked: Linked,
) -> Linked {
    let mut ids: HashMap<&'static str, Vec<Uuid>> = HashMap::new();
    for cluster in &linked.clusters {
        let of_table = ids.entry("KubernetesCluster").or_default();
        of_table.push(cluster.cluster_id);
    }
    for resource in &linked.resources {
        if let Some(table) = ai_resource_type_table(resource.resource_type.as_str()) {
            ids.entry(table).or_default().push(resource.resource_id);
        }
    }
    let mut readable: HashSet<Uuid> = HashSet::new();
    for (table, ids) in ids {
        readable.extend(viewer_readable_ids(service, project_id, props, table, &ids).await);
    }
    linked
        .clusters
        .retain(|of| readable.contains(&of.cluster_id));
    linked
        .resources
        .retain(|of| readable.contains(&of.resource_id));
    linked
}

#[cfg(test)]
mod tests {
    use ou_db_pg::{PgServiceConfig, SqlxPgExecutor, UserPermission, UserTenantAccessPermission};

    use super::*;
    use crate::auto_remediation::target_access::{
        GapBlocks, ResourceAiAgentSummary, TargetRemediationMode,
    };

    fn offline(title: &str) -> Vec<AiAccessGap> {
        vec![AiAccessGap {
            code: "offline",
            title: title.to_string(),
            description: String::new(),
            next_step: "Start it again.".to_string(),
            blocks: GapBlocks::Both,
        }]
    }

    fn cluster(id: u128, name: &str, gaps: Vec<AiAccessGap>) -> ClusterAiAccessStatus {
        ClusterAiAccessStatus {
            cluster_id: Uuid::from_u128(id),
            cluster_name: name.to_string(),
            cluster_identifier: name.to_string(),
            runner: None,
            kubectl_allowlist: Vec::new(),
            is_investigation_enabled: true,
            remediation_mode: TargetRemediationMode::Disabled,
            is_investigation_ready: gaps.is_empty(),
            is_remediation_ready: false,
            gaps,
        }
    }

    fn resource(
        kind: AiResourceType,
        id: u128,
        name: &str,
        gaps: Vec<AiAccessGap>,
    ) -> ResourceAiAccessStatus {
        ResourceAiAccessStatus {
            resource_type: kind,
            resource_id: Uuid::from_u128(id),
            resource_name: name.to_string(),
            agent: None,
            is_ai_investigation_enabled: true,
            ai_remediation_mode: TargetRemediationMode::Disabled,
            ai_command_allowlist: Vec::new(),
            is_investigation_ready: gaps.is_empty(),
            is_remediation_ready: false,
            gaps,
        }
    }

    fn payments() -> Option<PageCloudResource> {
        Some(PageCloudResource {
            name: "payments-db".to_string(),
            provider_resource_id: "arn:aws:rds:us-east-1:123456789012:db:payments".to_string(),
        })
    }

    #[test]
    fn a_turn_is_offered_only_the_commands_that_reach_something() {
        let mut offered = vec!["query_incidents".to_string()];
        let mut attach = |linked: Linked| {
            attach_page_infrastructure_tools(&mut offered, &linked.into_access(false));
            offered.clone()
        };
        let unreached = Linked {
            clusters: vec![cluster(1, "staging", offline("It is offline"))],
            ..Linked::default()
        };
        assert_eq!(attach(unreached), ["query_incidents"]);
        let one_cluster = || vec![cluster(1, "prod", Vec::new())];
        let clusters = Linked {
            clusters: one_cluster(),
            ..Linked::default()
        };
        let with_kubectl = ["query_incidents", "list_command_targets", "run_kubectl"];
        assert_eq!(attach(clusters), with_kubectl);
        let both = Linked {
            clusters: one_cluster(),
            resources: vec![resource(AiResourceType::Host, 2, "db", Vec::new())],
            cloud_resource: None,
        };
        let mut all = with_kubectl.to_vec();
        all.push("run_infrastructure_command");
        assert_eq!(attach(both), all);
    }

    #[test]
    fn a_personal_conversation_is_told_what_it_reaches_and_what_would_let_it_reach_the_rest(
    ) -> Result<(), String> {
        assert!(Linked::default().into_access(false).instructions.is_none());

        let linked = Linked {
            clusters: vec![
                cluster(1, "prod-eks", Vec::new()),
                cluster(
                    2,
                    "staging-eks",
                    offline("The Kubernetes AI agent is offline"),
                ),
            ],
            resources: vec![
                resource(AiResourceType::Host, 3, "app-1", Vec::new()),
                resource(
                    AiResourceType::DockerHost,
                    4,
                    "web-2",
                    offline("The Docker AI agent is offline"),
                ),
            ],
            cloud_resource: None,
        };
        let access = linked.into_access(true);
        assert!(access.has_cluster_access && access.has_infrastructure_access);
        let told = access.instructions.ok_or("instructions expected")?;
        for said in [
            "# Commands on infrastructure\n- You can run read-only commands on the infrastructure this conversation is about",
            "run_infrastructure_command on the resources marked READ access below, and run_kubectl on the Kubernetes clusters marked READ access below (list_command_targets lists them)",
            "with the reason and what would change it (What would let you run commands, below)",
            "\n\n# Cluster access\n- Cluster \"prod-eks\" (clusterId: ",
            "\n\n# Infrastructure access\n- Host \"app-1\" (resourceId: ",
            "\n\n# What would let you run commands\n- Cluster \"staging-eks\": The Kubernetes AI agent is offline. Start it again.\n- Docker host \"web-2\": The Docker AI agent is offline. Start it again.",
        ] {
            assert!(told.contains(said), "{said}\n---\n{told}");
        }
        assert!(told.contains(INFRASTRUCTURE_OUT_OF_VIEW_SECTION));
        // Its thread has instructions of its own, and the same sections.
        assert_eq!(access.sections.len(), 3);

        // Everything it is about is out of the person's view: that is all it is told.
        let nothing = Linked::default().into_access(true);
        assert_eq!(
            nothing.instructions.as_deref(),
            Some(INFRASTRUCTURE_OUT_OF_VIEW_SECTION)
        );
        Ok(())
    }

    #[test]
    fn the_page_of_a_cloud_resource_names_it_for_its_accounts_live_reads() -> Result<(), String> {
        let told = |account: ResourceAiAccessStatus| {
            let linked = Linked {
                clusters: Vec::new(),
                resources: vec![account],
                cloud_resource: payments(),
            };
            let told = linked.into_access(false).instructions;
            told.ok_or_else(|| "instructions expected".to_string())
        };
        let account = resource(AiResourceType::AwsAccount, 5, "prod", Vec::new());
        let by_connection = told(account.clone())?;
        assert!(by_connection.contains("- This page is about the cloud resource \"payments-db\", arn:aws:rds:us-east-1:123456789012:db:payments in its account's inventory. For its live state, its recent events or its logs, run cloud describe, cloud recent-events or cloud read-logs with that id on its account (run_infrastructure_command).\n"), "{by_connection}");
        assert!(
            by_connection.contains("LIVE READ access"),
            "{by_connection}"
        );

        // Only its agent can say what a change would do.
        let agent = Some(ResourceAiAgentSummary {
            id: Uuid::from_u128(6),
            is_online: true,
            resource_identifier: None,
            posture: None,
            last_alive_at: None,
        });
        let by_agent = told(ResourceAiAccessStatus { agent, ..account })?;
        assert!(
            by_agent.contains("cloud dry-run <change> with the same id"),
            "{by_agent}"
        );

        // An account no command reaches is not named one.
        let unread = resource(
            AiResourceType::AwsAccount,
            5,
            "prod",
            offline("No cloud connection reads this AWS account"),
        );
        assert!(!told(unread)?.contains("This page is about"));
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
               VALUES ($1, 1, $2, 'Host', $3, 'prod-host-1', 'connected', NOW(), '{"resourceType":"Host","resourceIdentifier":"prod-host-1","reachable":true,"allowWrites":false}'::jsonb)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(host_id)
        .execute(&pool)
        .await?;

        let aws_id = Uuid::new_v4();
        let cr_id = Uuid::new_v4();
        let cr_no_acct = Uuid::new_v4();
        let connection_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets")
               VALUES ($1, 1, $2, 'AWS', 'aws', '')"#,
        )
        .bind(connection_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        // No Cloud AI agent: the account is read through its connection.
        sqlx::query(
            r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider", "accountId", "cloudConnectionId", "environment", "aiRemediationMode", "isAiInvestigationEnabled", "isAiLogReadEnabled")
               VALUES ($1, 1, $2, 'AWS Prod', 'aws', '999888777666', $3, 'Production', 'Disabled', TRUE, TRUE)"#,
        )
        .bind(aws_id)
        .bind(project_id)
        .bind(connection_id)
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

        // 2. A cloud resource's page reaches its account, and names the resource for it.
        let cr_access = resolve_page_infrastructure(
            &pool,
            &service,
            project_id,
            &owner_props,
            &mk_ctx("Resource", Some(cr_id.to_string()), Some("CloudResource")),
        )
        .await;
        assert!(cr_access.has_infrastructure_access);
        assert!(cr_access.instructions.as_deref().unwrap_or("").contains(
            "arn:aws:ecs:us-east-1:999888777666:service/checkout in its account's inventory"
        ));
        assert_eq!(cr_access.reach.type_of_resource(aws_id), Ok("AwsAccount"));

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
