use ou_db_pg::{InteractionProps, UserPermission, UserTenantAccessPermission, UserType};
use uuid::Uuid;

use super::*;

fn props_with(project_id: Uuid, perms: &[(&str, Vec<String>, bool)]) -> InteractionProps {
    let mut props = InteractionProps {
        user_type: UserType::User,
        tenant_id: Some(project_id.to_string()),
        user_id: Some(Uuid::new_v4().to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: perms
                .iter()
                .map(|(p, labels, is_block)| UserPermission {
                    permission: (*p).to_string(),
                    label_ids: labels.clone(),
                    is_block_permission: *is_block,
                    scope: None,
                    team_id: None,
                    team_name: None,
                })
                .collect(),
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

#[test]
fn citation_labels_and_tool_gating_cover_all_tools_and_viewer_scopes() {
    for tool in all_tools() {
        let label = citation_label(tool.name);
        assert!(!label.is_empty(), "empty label for {}", tool.name);
    }
    for wf_tool in ASK_AI_WORKFLOW_READS {
        let label = citation_label(wf_tool);
        assert!(!label.is_empty());
    }
    assert_eq!(citation_label("custom_extra_tool"), "custom extra tool");

    // Every tool is offered (and fewer when clickhouse=false)
    assert!(offered_tool_names(true).len() > offered_tool_names(false).len());

    // Root and master admin use every tool
    let project = Uuid::new_v4();
    let root = InteractionProps::root();
    assert!(kept_tools(&root, project).is_empty());
    assert!(reads_all_of_tool(&root, "query_incidents"));
    assert!(reads_all_of_tool(&root, "unknown_tool"));

    let master = InteractionProps {
        is_master_admin: true,
        ..InteractionProps::default()
    };
    assert!(kept_tools(&master, project).is_empty());

    // ProjectOwner reads all tools without viewer filtering (including private-record tables)
    let pid = Uuid::new_v4();
    let owner = props_with(pid, &[("ProjectOwner", vec![], false)]);
    assert!(reads_all_of_tool(&owner, "query_incidents"));
    assert!(reads_all_of_tool(&owner, "search_docs"));
    assert!(!reads_all_of_tool(&owner, "nonexistent_tool_xyz"));

    // Label-scoped viewer cannot bypass viewer filtering on private records or label-blocked tables
    let lbl = Uuid::new_v4().to_string();
    let inc_perm = read_permissions_of("Incident")
        .and_then(|(v, _)| v.into_iter().find(|p| p.starts_with("Read")))
        .unwrap_or("ReadIncident");
    let docker_perm = read_permissions_of("DockerHost")
        .and_then(|(v, _)| v.into_iter().find(|p| p.starts_with("Read")))
        .unwrap_or("ReadDockerHost");
    let metric_perm = read_permissions_of("MetricItemV3")
        .and_then(|(v, _)| v.into_iter().find(|p| p.starts_with("Read")))
        .unwrap_or("ReadTelemetryServiceMetrics");
    let wf_perm = read_permissions_of("Workflow")
        .and_then(|(v, _)| v.into_iter().find(|p| p.starts_with("Read")))
        .unwrap_or("ReadWorkflow");
    let mon_perm = read_permissions_of("Monitor")
        .and_then(|(v, _)| v.into_iter().find(|p| p.starts_with("Read")))
        .unwrap_or("ReadMonitor");
    let scoped = props_with(
        pid,
        &[
            (inc_perm, vec![lbl.clone()], false),
            (docker_perm, vec![], false),
            (metric_perm, vec![], false),
            (wf_perm, vec![], false),
        ],
    );
    assert!(!reads_all_of_tool(&scoped, "query_incidents"));
    assert!(!reads_all_of_tool(&scoped, "get_ai_investigation"));
    let kept_from_scoped = kept_tools(&scoped, pid);
    assert!(!kept_from_scoped.contains("query_incidents"));
    assert!(!kept_from_scoped.contains("query_containers"));
    assert!(!kept_from_scoped.contains("query_workflows"));
    assert!(!kept_from_scoped.contains(FIND_WORKFLOW_COMPONENTS));
    assert!(kept_from_scoped.contains("query_monitors"));

    // Non-owner with project-wide incident read still cannot bypass private-record privacy
    let member = props_with(pid, &[(inc_perm, vec![], false), (mon_perm, vec![], false)]);
    assert!(!reads_all_of_tool(&member, "query_incidents"));
    assert!(reads_all_of_tool(&member, "query_monitors"));

    // Unknown table returns None / false
    assert!(read_permissions_of("NoSuchTableXYZ").is_none());
    let held = RbacEngine::held_permissions_for(&member, Some(&pid.to_string()));
    assert!(!reads_whole_table(&held, "NoSuchTableXYZ"));
    assert!(readers_of(&["NoSuchTableXYZ"]).is_empty());
}
