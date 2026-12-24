use super::super::*;
use super::*;

#[tokio::test]
async fn in_memory_core_store_helpers_and_github_welcome_channel_paths_work(
) -> Result<(), Box<dyn std::error::Error>> {
    let store = InMemoryCoreStore::new();
    let pid = "proj-1";
    let uid = "user-1";

    // Session / registration / routine email / revoke helpers
    assert!(!store.is_session_revoked("sess-1"));
    assert!(store.registration_token("tok-1").is_none());
    assert!(!store.has_reduced_routine_emails(pid, uid));
    assert!(store.revoked_all_sessions_reasons(uid).is_empty());

    store.insert_project(ProjectRecord::new(pid, "Acme"));
    store.insert_team_member(TeamMemberRecord {
        id: "tm-1".to_string(),
        project_id: pid.to_string(),
        team_id: "t-1".to_string(),
        user_id: Some(uid.to_string()),
        email: "u1@example.com".to_string(),
        name: "User 1".to_string(),
        has_accepted_invitation: true,
        has_signed_up: true,
        invitation_email_sent: true,
        invitation_token: "tok-1".to_string(),
    });
    store.insert_team_member(TeamMemberRecord {
        id: "tm-2".to_string(),
        project_id: pid.to_string(),
        team_id: "t-1".to_string(),
        user_id: Some("user-2".to_string()),
        email: "u2@example.com".to_string(),
        name: "User 2".to_string(),
        has_accepted_invitation: false,
        has_signed_up: false,
        invitation_email_sent: true,
        invitation_token: "tok-2".to_string(),
    });

    // Welcome checklist helpers
    store.set_project_welcome_checklist(
        pid,
        Some(json!(["uptime"])),
        Some(json!({"startedWithOutcomes": true})),
    );
    store.set_project_welcome_checklist(pid, None, None);
    store.set_project_milestones(pid, vec!["first_monitor_created".to_string()]);
    assert_eq!(store.list_project_milestones(pid).await?.len(), 1);
    assert_eq!(
        store.read_legacy_checklist_counts(pid).await?.team_members,
        2
    );
    store.set_legacy_checklist_counts(
        pid,
        LegacyChecklistCounts {
            monitors: 5,
            status_pages: 1,
            team_members: 3,
            on_call_policies: 2,
        },
    );
    assert_eq!(store.read_legacy_checklist_counts(pid).await?.monitors, 5);
    store.set_finished_tool_import(pid, true);
    assert!(store.has_finished_tool_import(pid).await?);
    store.set_finished_tool_import(pid, false);
    assert!(!store.has_finished_tool_import(pid).await?);
    store.set_policy_pages_someone(pid, true);
    assert!(store.has_policy_that_pages_someone(pid, false).await?);
    store.set_policy_pages_someone(pid, false);
    assert!(!store.has_policy_that_pages_someone(pid, false).await?);
    assert!(store.has_pending_project_invitation(pid).await?);

    // Phone / app reachability (non-member, explicit flag, verified SMS channel)
    assert_eq!(
        store
            .can_user_be_paged_by_phone_or_app(pid, "stranger")
            .await?,
        None
    );
    store.set_user_phone_or_app_reachable(pid, uid, true);
    assert_eq!(
        store.can_user_be_paged_by_phone_or_app(pid, uid).await?,
        Some(true)
    );
    let uid3 = "user-3";
    store.insert_team_member(TeamMemberRecord {
        id: "tm-3".to_string(),
        project_id: pid.to_string(),
        team_id: "t-1".to_string(),
        user_id: Some(uid3.to_string()),
        email: "u3@example.com".to_string(),
        name: "User 3".to_string(),
        has_accepted_invitation: true,
        has_signed_up: true,
        invitation_email_sent: true,
        invitation_token: "tok-3".to_string(),
    });
    store.insert_notification_channel(NotificationChannelRecord {
        id: "ch-sms".to_string(),
        project_id: pid.to_string(),
        user_id: uid3.to_string(),
        kind: VerificationChannelKind::Sms,
        address: "+15551234567".to_string(),
        is_verified: true,
        is_added_by_admin: false,
        verification_code_digest: None,
        verification_code_expires_at_ms: None,
        verification_failed_attempts: 0,
        verification_code_sent_at_ms: None,
        last_send_error: None,
        referenced_by_rules_count: 0,
    });
    assert_eq!(
        store.can_user_be_paged_by_phone_or_app(pid, uid3).await?,
        Some(true)
    );

    // GitHub installation binding, repo import/reconnect/skip/find/remove, installation deleted webhook
    store
        .bind_project_github_installation(pid, "inst-42")
        .await?;
    assert_eq!(
        store
            .list_project_ids_for_github_installation("inst-42")
            .await?,
        vec![pid.to_string()]
    );
    let repos = vec![GitHubInstallationRepository {
        full_name: "acme/app".to_string(),
        description: None,
        organization_name: "acme".to_string(),
        repository_name: "app".to_string(),
        default_branch: String::new(),
        html_url: "https://github.com/acme/app".to_string(),
    }];
    assert_eq!(
        store
            .import_github_repositories_for_project(pid, "inst-42", &repos)
            .await?,
        (1, 0, 0)
    );
    assert_eq!(
        store
            .import_github_repositories_for_project(pid, "inst-42", &repos)
            .await?,
        (0, 0, 1)
    );
    assert!(store
        .find_connected_github_repository("inst-42", "acme", "app")
        .await?
        .is_some());
    assert_eq!(
        store
            .import_github_repositories_for_project(pid, "inst-99", &repos)
            .await?,
        (0, 1, 0)
    );
    assert_eq!(
        store
            .remove_github_repositories_for_installation("inst-99", &["acme/app".to_string()])
            .await?,
        1
    );
    store
        .record_github_webhook(
            "installation",
            json!({"action": "deleted", "installation": {"id": 42}}),
        )
        .await?;
    assert!(store
        .list_project_ids_for_github_installation("42")
        .await?
        .is_empty());

    // Email logs filtering & pagination
    store.insert_global_config(GlobalConfigState {
        email_logs: vec![
            json!({"status": "sent", "to": "a@example.com", "projectId": pid, "subject": "Hi"}),
            json!({"status": "error", "toEmail": "b@example.com", "subject": "Fail"}),
        ],
        ..GlobalConfigState::default()
    });
    let (failed_logs, _) = store.list_server_email_logs(true, 0, 10).await?;
    assert_eq!(failed_logs.len(), 1);
    assert_eq!(failed_logs[0].to_email, "b@example.com");

    // Channel verification & deletion impact
    store.insert_notification_channel(NotificationChannelRecord {
        id: "ch-call".to_string(),
        project_id: pid.to_string(),
        user_id: uid3.to_string(),
        kind: VerificationChannelKind::Call,
        address: "+1 (555) 123-4567".to_string(),
        is_verified: false,
        is_added_by_admin: false,
        verification_code_digest: None,
        verification_code_expires_at_ms: None,
        verification_failed_attempts: 0,
        verification_code_sent_at_ms: None,
        last_send_error: None,
        referenced_by_rules_count: 0,
    });
    let matched = store
        .verify_matching_call_numbers_for_sms(pid, uid3, "+15551234567", None)
        .await?;
    assert_eq!(matched, 1);
    let impact = store
        .get_notification_method_deletion_impact(pid, uid3, VerificationChannelKind::Sms, "ch-sms")
        .await?;
    assert_eq!(impact.verified_method_count_after_deletion, 1);
    assert_eq!(impact.reachability, "DependsOnProjectSettings");

    // Misc seeders (monitor telemetry, cloud endpoint suggestions, blocking alert policies, series open records, global runner, auto-import rule)
    store.insert_api_key_allow("ak-1", "ReadMonitor", &["lbl-1"]);
    store.insert_auto_import_rule(AutoImportRuleRecord {
        id: "air-1".to_string(),
        project_id: pid.to_string(),
        name: "Rule".to_string(),
        monitor_template_id: None,
        ..AutoImportRuleRecord::default()
    });
    store.set_template_blocking_alert_policies("tpl-1", vec!["Pol 1".to_string()]);
    store.set_series_open_records("mon-1", "Incident", Vec::new());
    store.set_monitor_probe_telemetry(MonitorProbeTelemetry {
        monitor_id: "mon-1".to_string(),
        last_checked_at_ms: Some(1_000),
        response_time_in_ms: Some(25.0),
    });
    store.set_cloud_endpoint_suggestions("mon-1", Vec::new());
    store.insert_global_runner(GlobalRunnerRecord {
        id: "gr-1".to_string(),
        name: "Runner".to_string(),
        ..GlobalRunnerRecord::default()
    });
    Ok(())
}
