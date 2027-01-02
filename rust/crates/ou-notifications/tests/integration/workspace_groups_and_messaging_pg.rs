//! Integration coverage for `workspace_user_groups::manager`, `workspace_user_groups::engine`,
//! `playbook_approval`, `workspace_messaging` (`channel_messages`, playbook approval rendering,
//! posting & refreshing, `refresh_kept_message_blocks`), and
//! `record_channels::{card_lines, live}` against live PostgreSQL and local Slack/Teams mocks.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use chrono::Utc;
use ou_db_pg::workspace_messaging::{
    PlaybookApproval, WorkspaceEventType, WorkspaceMessage, WorkspaceMessageBlocks,
    WorkspaceMessaging, WorkspaceRecord, WorkspaceType,
};
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use ou_markdown::FeedMarkdown;
use ou_notifications::playbook_approval::{
    action_of, action_title, acts_on_entities, approve_some_card, approve_some_modal,
    decision_buttons, encode_value, is_approval_action, is_slack_box_ticked, is_teams_box_ticked,
    read_press_value, slack_ticked_fields, target_field, targets_digest, teams_ticked_fields,
    undo_action_of, ApprovalEvidence, ApprovalRound, ApprovalSigningKey, ApprovalSource,
    ApprovalTargetView, ApprovalWords, ApproveSomeForm, FormTarget, APPROVE, REJECT,
    SLACK_TICKED_VALUE, SUBMIT_APPROVE_SOME, VIEW_APPROVE_SOME,
};
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use ou_notifications::workspace_user_groups::manager::{
    parse_object_id, ConnectRequest, ManagerError, WorkspaceUserGroupManager,
};
use ou_notifications::workspace_user_groups::{
    GroupWorkspace, Problem, TeamsAppCredentials, UserGroupError, WorkspaceUserGroupSync,
};
use ou_wire::ExceptionCode;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const TENANT_ID: &str = "11111111-2222-4333-8444-555555555555";
const TEAM_ID: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";

#[derive(Debug, Default)]
struct MockState {
    slack_groups: Vec<Value>,
    teams_tags: Vec<Value>,
    slack_create_err: Option<String>,
    calls: Vec<(String, String)>,
}

type SharedMock = Arc<Mutex<MockState>>;

async fn mock_api(
    State(shared): State<SharedMock>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> Response {
    let path = percent_encoding::percent_decode_str(uri.path())
        .decode_utf8_lossy()
        .to_string();
    let parsed: Value = serde_json::from_slice(&body).unwrap_or_else(|_| {
        Value::Object(
            url::form_urlencoded::parse(&body)
                .map(|(k, v)| (k.to_string(), json!(v)))
                .collect(),
        )
    });
    let mut st = shared.lock();
    st.calls.push((method.to_string(), path.clone()));
    let ok = |v: Value| (StatusCode::OK, Json(v)).into_response();

    match (method.as_str(), path.as_str()) {
        // ---- Slack ----
        ("POST", "/api/usergroups.list") => {
            ok(json!({ "ok": true, "usergroups": st.slack_groups }))
        }
        ("POST", "/api/usergroups.create") => {
            if let Some(err) = st.slack_create_err.clone() {
                return ok(json!({ "ok": false, "error": err }));
            }
            let name = parsed["name"].as_str().unwrap_or("On-Call");
            let handle = parsed["handle"].as_str().unwrap_or("oncall");
            let id = format!("SNEW{}", st.slack_groups.len() + 1);
            let grp = json!({
                "id": id,
                "name": name,
                "handle": handle,
                "user_count": 0,
                "date_delete": 0
            });
            st.slack_groups.push(grp.clone());
            ok(json!({ "ok": true, "usergroup": grp }))
        }
        ("POST", "/api/usergroups.users.list") => ok(json!({ "ok": true, "users": ["U1"] })),
        ("POST", "/api/usergroups.users.update") => ok(json!({ "ok": true })),
        ("POST", "/api/usergroups.enable") => ok(json!({ "ok": true })),
        ("POST", "/api/users.lookupByEmail") => ok(json!({ "ok": true, "user": { "id": "U1" } })),
        ("POST", "/api/conversations.history") => ok(json!({
            "ok": true,
            "messages": [
                { "text": "DB latency rising", "user": "U1", "ts": "1700000100.000100" },
                { "text": "Mitigation applied", "username": "bot", "ts": "1700000200.000100" }
            ],
            "has_more": false
        })),
        ("POST", "/api/conversations.list") => ok(json!({
            "ok": true,
            "channels": [{ "id": "C_SEC", "name": "sec-ops", "is_member": true }]
        })),
        ("POST", "/api/chat.postMessage") => ok(json!({
            "ok": true,
            "channel": parsed["channel"],
            "ts": "1700000300.000100"
        })),
        ("POST", "/api/chat.update") => ok(json!({
            "ok": true,
            "channel": parsed["channel"],
            "ts": parsed["ts"]
        })),
        ("POST", p) if p.starts_with("/api/") => ok(json!({ "ok": true })),

        // ---- Teams / Entra / Graph ----
        ("POST", p) if p.ends_with("/oauth2/v2.0/token") => {
            ok(json!({ "access_token": "tok-teams", "expires_in": 3600 }))
        }
        ("GET", p) if p.contains("/v3/conversations/") && p.ends_with("/pagedmembers") => {
            ok(json!({
                "members": [{
                    "id": "29:alice",
                    "aadObjectId": "entra-u1",
                    "email": "alice@wug.test",
                    "userPrincipalName": "alice@wug.test",
                    "name": "Alice"
                }]
            }))
        }
        ("GET", p) if p.ends_with("/tags") => ok(json!({ "value": st.teams_tags })),
        ("POST", p) if p.ends_with("/tags") => {
            let name = parsed["displayName"].as_str().unwrap_or("On-Call");
            let tag = json!({
                "id": "TAG_CREATED_1",
                "displayName": name,
                "memberCount": 1
            });
            st.teams_tags.push(tag.clone());
            (StatusCode::CREATED, Json(tag)).into_response()
        }
        ("GET", p) if p.contains("/tags/") && p.ends_with("/members") => {
            ok(json!({ "value": [{ "id": "m1", "userId": "entra-u1" }] }))
        }
        ("GET", p) if p.contains("/channels/") && p.ends_with("/messages") => ok(json!({
            "value": [{
                "id": "tm-1",
                "messageType": "message",
                "createdDateTime": "2026-07-01T10:00:00Z",
                "from": { "user": { "id": "entra-u1", "displayName": "Alice" } },
                "body": { "contentType": "html", "content": "<p>Investigating alert</p>" }
            }]
        })),
        ("GET", p) if p.ends_with("/installedApps") => ok(json!({
            "value": [{ "teamsApp": { "externalId": "teams-cid" } }]
        })),
        ("GET", p) if p.ends_with("/channels") => ok(json!({
            "value": [{ "id": "19:sec@thread.tacv2", "displayName": "sec-ops" }]
        })),
        ("POST", p) if p.contains("/v3/conversations/") && p.ends_with("/activities") => {
            (StatusCode::CREATED, Json(json!({ "id": "act-1" }))).into_response()
        }
        ("PUT", p) if p.contains("/v3/conversations/") && p.contains("/activities/") => {
            ok(json!({ "id": "act-1" }))
        }
        _ => ok(json!({ "ok": true })),
    }
}

async fn start_mock() -> TestResult<(String, SharedMock, tokio::task::JoinHandle<()>)> {
    let shared: SharedMock = Arc::new(Mutex::new(MockState::default()));
    let app = Router::new()
        .fallback(mock_api)
        .with_state(Arc::clone(&shared));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((origin, shared, task))
}

fn owner_props(project_id: Uuid, user_id: Uuid) -> InteractionProps {
    let mut props = InteractionProps::public();
    props.tenant_id = Some(project_id.to_string());
    props.user_id = Some(user_id.to_string());
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

#[test]
fn playbook_approval_wording_modals_cards_and_decrypted_auth_helpers() {
    let signing_key = ApprovalSigningKey::known("test-signing-key-secret");
    assert!(format!("{signing_key:?}").contains("is_known: true"));
    assert_eq!(signing_key.get(), Some("test-signing-key-secret"));

    assert!(is_approval_action(APPROVE));
    assert!(is_approval_action(VIEW_APPROVE_SOME));
    assert!(is_approval_action(SUBMIT_APPROVE_SOME));
    assert!(is_approval_action(REJECT));
    assert!(!is_approval_action("OtherAction"));
    assert_eq!(action_of(REJECT), "reject this playbook step");
    assert_eq!(action_of(APPROVE), "approve this playbook step");

    // action_title, acts_on_entities, undo_action_of across all action families + fallback.
    for action in [
        "block_ip_on_firewall",
        "block_ip_on_waf",
        "add_to_blocklist",
        "suspend_user",
        "revoke_user_sessions",
        "reset_user_password",
        "isolate_host",
        "quarantine_pod",
        "disable_api_key",
        "create_incident",
        "unknown_custom_action",
    ] {
        assert!(!action_title(action).is_empty());
        let _ = acts_on_entities(action);
        let _ = undo_action_of(action);
    }

    let words = ApprovalWords::in_english();
    let through = words.action("block_ip_on_waf", Some("Cloudflare"));
    assert!(through.markdown.contains("Cloudflare"));
    assert!(through.text.contains("Cloudflare"));
    let alone = words.action("block_ip_on_waf", None);
    assert!(alone.markdown.starts_with("**"));
    assert!(!alone.text.is_empty());

    // All ApprovalSource variants.
    for src in [
        ApprovalSource::OneUptimeAi,
        ApprovalSource::AutomaticResponse {
            policy_name: "AutoBlock".into(),
        },
        ApprovalSource::Person {
            person_name: "Alice".into(),
            playbook_name: String::new(),
        },
        ApprovalSource::Person {
            person_name: "Alice".into(),
            playbook_name: "Contain".into(),
        },
        ApprovalSource::Playbook {
            playbook_name: "Contain".into(),
            trigger: "Case Opened".into(),
        },
        ApprovalSource::Playbook {
            playbook_name: "Contain".into(),
            trigger: "Detection Added".into(),
        },
        ApprovalSource::Playbook {
            playbook_name: "Contain".into(),
            trigger: "Triaged as Likely Malicious".into(),
        },
        ApprovalSource::Playbook {
            playbook_name: "Contain".into(),
            trigger: "Manual".into(),
        },
    ] {
        assert!(!words.source(&src).markdown.is_empty());
    }

    // All ApprovalEvidence variants (markdown + plain text).
    let evidence = vec![
        ApprovalEvidence::Requests {
            rejected: 12,
            reached_app: 3,
            errored: 1,
            reached_database: 2,
        },
        ApprovalEvidence::ThreatIntel(vec!["198.51.100.7 (AbuseIPDB)".into()]),
        ApprovalEvidence::NotProtected,
        ApprovalEvidence::NotOwnAddress(vec!["198.51.100.7".into()]),
        ApprovalEvidence::NoSignedInUser(vec!["198.51.100.7".into()]),
    ];
    assert_eq!(words.evidence(&evidence).len(), 5);

    assert!(!words.undo(Some("unblock_ip_on_waf")).markdown.is_empty());
    assert!(!words.undo(None).text.is_empty());

    // All ApprovalTargetView states (proposed, acted, skipped, protected, failed, undone).
    for (state, detail, prot, undone) in [
        ("proposed", None, None, None),
        ("acted", Some("blocked 24h"), None, None),
        ("skipped", Some("left out by reviewer"), None, None),
        ("protected", None, Some("Corporate NAT"), None),
        ("failed", Some("timeout"), None, None),
        ("undone", None, None, Some("Bob")),
    ] {
        let view = ApprovalTargetView {
            value: "198.51.100.7".into(),
            reason: "SQLi probe".into(),
            state: state.into(),
            detail: detail.map(str::to_string),
            protected_by: prot.map(str::to_string),
            undone_by_name: undone.map(str::to_string),
            undone_at: undone.map(|_| Utc::now()),
        };
        let line = words.target(&view);
        assert!(line.text.contains("198.51.100.7"));
        assert!(line.markdown.contains("`198.51.100.7`"));
    }
    for (reason, why) in [
        ("Threat Intel", "known to threat intel"),
        ("On the Case", "one of the case's addresses"),
        (
            "In the Campaign",
            "sent the same requests with the same tools as the case's address",
        ),
        ("", "the case is grouped on it"),
    ] {
        assert_eq!(
            words
                .target(&ApprovalTargetView::proposed("198.51.100.7", reason))
                .text,
            format!("198.51.100.7: {why}")
        );
    }

    // Round signing, Approve Some modal & card, ticked checkbox extraction, decision buttons.
    let digest = targets_digest(
        "block_ip_on_waf",
        Some(&json!("conn-1")),
        &[
            json!({"value": "198.51.100.7"}),
            json!({"value": "198.51.100.8"}),
        ],
    );
    let round = ApprovalRound {
        project_id: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        security_case_id: Uuid::new_v4(),
        step_index: 1,
        step_id: "step-block".into(),
        targets_digest: digest,
    };
    let signed_val = encode_value(&round, "test-signing-key-secret");
    assert_eq!(
        read_press_value(&signed_val, Some("test-signing-key-secret")),
        Some(round.clone())
    );
    assert_eq!(read_press_value(&signed_val, None), None);
    assert_eq!(
        read_press_value("tampered", Some("test-signing-key-secret")),
        None
    );

    let form = ApproveSomeForm {
        round: round.clone(),
        words,
        action: FeedMarkdown::as_markdown("**Block IP**"),
        targets: vec![
            FormTarget {
                label: "198.51.100.7 — SQLi".into(),
                value: "198.51.100.7".into(),
            },
            FormTarget {
                label: "198.51.100.8 — Brute force".into(),
                value: "198.51.100.8".into(),
            },
        ],
    };
    let modal = approve_some_modal(&form, "test-signing-key-secret");
    assert_eq!(modal["type"], "modal");
    let card = approve_some_card(&form, "test-signing-key-secret");
    assert_eq!(card["type"], "AdaptiveCard");

    let btns_multi = decision_buttons(&round, 2, "test-signing-key-secret", words);
    assert_eq!(btns_multi.len(), 3);
    let btns_single = decision_buttons(&round, 1, "test-signing-key-secret", words);
    assert_eq!(btns_single.len(), 2);

    let f0 = target_field(0);
    let f1 = target_field(1);
    let mut slack_state = Map::new();
    slack_state.insert(
        f0.clone(),
        json!({ f0.clone(): { "selected_options": [{ "value": SLACK_TICKED_VALUE }] } }),
    );
    slack_state.insert(
        f1.clone(),
        json!({ f1.clone(): { "selected_options": [] } }),
    );
    assert!(is_slack_box_ticked(slack_state.get(&f0)));
    assert!(!is_slack_box_ticked(slack_state.get(&f1)));
    assert_eq!(slack_ticked_fields(Some(&slack_state)), vec![f0.clone()]);

    let teams_data = json!({ f0.clone(): "true", f1.clone(): "false" });
    assert!(is_teams_box_ticked(teams_data.get(&f0)));
    assert!(!is_teams_box_ticked(teams_data.get(&f1)));
    assert_eq!(teams_ticked_fields(&teams_data), vec![f0]);

    // Manager error text mappings across Slack & Teams error codes.
    assert!(parse_object_id("not-a-uuid").is_none());
    assert_eq!(ManagerError::BadData("bad".into()).to_string(), "bad");
    assert_eq!(ManagerError::NotFound("nf".into()).to_string(), "nf");
    for detail in [
        "paid_teams_only",
        "missing_scope",
        "handle_already_exists",
        "name_already_exists",
        "invalid_handle",
        "usergroup_not_found",
        "other_error",
    ] {
        let err = UserGroupError {
            problem: Problem::Refused,
            detail: Some(detail.into()),
            retry_after_seconds: None,
        };
        let txt = WorkspaceUserGroupManager::connect_error_text(
            GroupWorkspace::Slack,
            &err,
            Some("oncall"),
            Some("On-Call"),
            "OneUptime",
        );
        assert!(!txt.is_empty());
    }
    let teams_err = UserGroupError {
        problem: Problem::MissingPermission,
        detail: Some("Forbidden".into()),
        retry_after_seconds: None,
    };
    assert!(!WorkspaceUserGroupManager::connect_error_text(
        GroupWorkspace::MicrosoftTeams,
        &teams_err,
        None,
        Some("SRE"),
        "OneUptime",
    )
    .is_empty());
}

#[tokio::test]
async fn workspace_user_group_manager_full_lifecycle_and_channel_history_and_playbook_approval_pg(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (origin, mock, server) = start_mock().await?;

    mock.lock().slack_groups = vec![json!({
        "id": "S_EXISTING",
        "name": "Existing On-Call",
        "handle": "existing-oncall",
        "user_count": 1,
        "date_delete": 0
    })];
    mock.lock().teams_tags = vec![json!({
        "id": "TAG_EXISTING",
        "displayName": "SRE Tag",
        "memberCount": 1
    })];

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let sched_a = Uuid::new_v4();
    let sched_b = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'WUG', $2)"#,
    )
    .bind(project_id)
    .bind(format!("wug-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug") VALUES ($1, 1, 'Alice', 'alice@wug.test', $2)"#,
    )
    .bind(user_id)
    .bind(format!("u-{}", user_id.simple()))
    .execute(&pool)
    .await?;
    let team_row_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'On-Call Team', $3)"#,
    )
    .bind(team_row_id)
    .bind(project_id)
    .bind(format!("t-{}", team_row_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_row_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    for (sid, sname) in [(sched_a, "Primary"), (sched_b, "Secondary")] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug", "currentUserIdOnRoster")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(sname)
        .bind(format!("s-{}", sid.simple()))
        .bind(user_id)
        .execute(&pool)
        .await?;
    }

    // Seed Slack and Microsoft Teams project auth tokens + user workspace links.
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
           ("_id", "version", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData", "createdByActorType")
           VALUES
             ($1, 1, $3, 'Slack', 'T_WUG', 'xoxb-wug', '{"teamId":"T_WUG","botUserId":"B_WUG"}'::jsonb, 'System'),
             ($2, 1, $3, 'MicrosoftTeams', $4, 'teams-tok', $5, 'System')"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(TENANT_ID)
    .bind(json!({
        "tenantId": TENANT_ID,
        "botId": "teams-cid",
        "installedTeams": {
            "19:sre-team@thread.tacv2": {
                "graphTeamId": TEAM_ID,
                "teamsThreadId": "19:sre-team@thread.tacv2",
                "name": "SRE Team",
                "serviceUrl": origin
            }
        },
        "availableTeams": { TEAM_ID: { "id": TEAM_ID, "name": "SRE Team" } }
    }))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserAuthToken"
           ("_id", "version", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken", "miscData")
           VALUES
             ($1, 1, $3, $4, 'Slack', 'U1', '', '{}'::jsonb),
             ($2, 1, $3, $4, 'MicrosoftTeams', 'entra-u1', '', '{}'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let slack_client = SlackClient::new(format!("{origin}/api/"), false);
    let mut teams_client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    teams_client.sign_in_origin_override = Some(origin.clone());
    teams_client.graph_origin_override = Some(origin.clone());
    teams_client.retry_base_delay = std::time::Duration::from_millis(1);
    teams_client.retry_max_delay = std::time::Duration::from_millis(5);
    let teams_app = TeamsAppCredentials {
        client_id: Some("teams-cid".into()),
        client_secret: Some("teams-sec".into()),
        tenant_id: Some(TENANT_ID.into()),
    };

    let engine = WorkspaceUserGroupSync::new(pool.clone(), Arc::clone(&service))
        .with_slack(&slack_client)
        .with_teams(teams_client.clone(), teams_app.clone());
    let mgr = WorkspaceUserGroupManager::new(&engine);
    let props = owner_props(project_id, user_id);

    // 1. Available Slack groups & Teams teams/tags.
    let avail_slack = mgr
        .available(GroupWorkspace::Slack, None, project_id, &props)
        .await?;
    assert_eq!(avail_slack.groups.len(), 1);
    let avail_teams = mgr
        .available(
            GroupWorkspace::MicrosoftTeams,
            Some(TEAM_ID),
            project_id,
            &props,
        )
        .await?;
    assert_eq!(avail_teams.teams.len(), 1);
    assert_eq!(avail_teams.groups.len(), 1);

    // 2. Connect validation errors: missing workspace, bad schedule id.
    assert!(mgr
        .connect(&ConnectRequest::default(), project_id, &props)
        .await
        .is_err());
    assert!(mgr
        .connect(
            &ConnectRequest {
                workspace_type: Some(GroupWorkspace::Slack),
                on_call_duty_policy_schedule_id: "bad-id".into(),
                ..ConnectRequest::default()
            },
            project_id,
            &props
        )
        .await
        .is_err());

    // 3. Connect Slack (create new group) to sched_a, then attach sched_b to same group,
    // sync_again, views_for_schedule, disconnect sched_b (keeps group), disconnect sched_a (deletes).
    let created_slack = mgr
        .connect(
            &ConnectRequest {
                on_call_duty_policy_schedule_id: sched_a.to_string(),
                workspace_type: Some(GroupWorkspace::Slack),
                new_group_name: Some("Primary On-Call".into()),
                new_group_handle: Some("primary-oncall".into()),
                ..ConnectRequest::default()
            },
            project_id,
            &props,
        )
        .await?;
    let slack_grp_id = Uuid::parse_str(&created_slack.workspace_user_group_id)?;
    let created_ws_group_id: String = sqlx::query_scalar(
        r#"SELECT "workspaceGroupId" FROM "WorkspaceUserGroup" WHERE "_id" = $1"#,
    )
    .bind(slack_grp_id)
    .fetch_one(&pool)
    .await?;

    // Attach second schedule to the existing Slack group ID.
    let reattached = mgr
        .connect(
            &ConnectRequest {
                on_call_duty_policy_schedule_id: sched_b.to_string(),
                workspace_type: Some(GroupWorkspace::Slack),
                workspace_group_id: Some(created_ws_group_id),
                ..ConnectRequest::default()
            },
            project_id,
            &props,
        )
        .await?;
    assert_eq!(
        reattached.workspace_user_group_id,
        created_slack.workspace_user_group_id
    );
    assert_eq!(reattached.schedules.len(), 2);

    // Connect Teams tag by name (reusing existing tag & creating a new tag).
    let teams_view = mgr
        .connect(
            &ConnectRequest {
                on_call_duty_policy_schedule_id: sched_a.to_string(),
                workspace_type: Some(GroupWorkspace::MicrosoftTeams),
                workspace_team_id: Some(TEAM_ID.into()),
                tag_name: Some("Brand New Tag".into()),
                ..ConnectRequest::default()
            },
            project_id,
            &props,
        )
        .await?;
    assert_eq!(teams_view.workspace_type, "MicrosoftTeams");

    let views = mgr.views_for_schedule(sched_a, project_id, &props).await?;
    assert_eq!(views.len(), 2);
    let resynced = mgr
        .sync_again(slack_grp_id, Some(sched_a), project_id, &props)
        .await?;
    assert_eq!(
        resynced.workspace_user_group_id,
        created_slack.workspace_user_group_id
    );

    // Disconnect sched_b (group stays), then sched_a (group deleted), plus no-op on already-disconnected.
    mgr.disconnect(slack_grp_id, sched_b, project_id, &props)
        .await?;
    mgr.disconnect(slack_grp_id, sched_b, project_id, &props)
        .await?;
    mgr.disconnect(slack_grp_id, sched_a, project_id, &props)
        .await?;
    assert!(mgr
        .view(slack_grp_id, None, project_id, &props)
        .await?
        .is_none());

    // 4. LiveWorkspaceMessaging: channel_messages (Slack & Teams), connected_workspaces,
    // render_playbook_approval, post_playbook_approval, refresh_playbook_approvals,
    // refresh_kept_message_blocks, post_message with CreatedCard on Incident.
    let messaging = LiveWorkspaceMessaging::new(pool.clone(), service, "https://oneuptime.test")
        .with_slack_client(slack_client)
        .with_teams_client(teams_client)
        .with_teams_app(teams_app)
        .with_approval_signing_key(ApprovalSigningKey::known("approval-secret-key"))
        .with_topic_settle_time(Duration::from_millis(10));
    assert!(format!("{messaging:?}").contains("LiveWorkspaceMessaging"));

    assert_eq!(
        messaging
            .connected_workspaces(&project_id.to_string())
            .await,
        [WorkspaceType::Slack, WorkspaceType::MicrosoftTeams]
    );

    let slack_hist = messaging
        .channel_messages(
            &project_id.to_string(),
            &json!([{ "id": "C_SEC", "workspaceType": "Slack", "name": "sec-ops" }]),
            10,
            None,
        )
        .await;
    assert_eq!(slack_hist.len(), 2);
    let teams_hist = messaging
        .channel_messages(
            &project_id.to_string(),
            &json!([{ "id": "19:sec@thread.tacv2", "workspaceType": "MicrosoftTeams", "name": "sec-ops", "teamId": TEAM_ID }]),
            10,
            None,
        )
        .await;
    assert_eq!(teams_hist.len(), 1);

    // Seed a SecurityCase, SecurityPlaybookRun (Waiting for Approval),
    // and a SecurityCase WorkspaceNotificationRule wanting approval requests.
    let case_id = Uuid::new_v4();
    let case_status_id = Uuid::new_v4();
    let case_priority_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "order", "isNewStatus")
           VALUES ($1, 1, $2, 'New', $3, '#ef4444', 1, TRUE)"#,
    )
    .bind(case_status_id)
    .bind(project_id)
    .bind(format!("cs-{}", case_status_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', $3, '#f97316', 1)"#,
    )
    .bind(case_priority_id)
    .bind(project_id)
    .bind(format!("cp-{}", case_priority_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "title", "securityCaseStatusId", "securityCasePriorityId", "caseNumber", "caseNumberWithPrefix")
           VALUES ($1, 1, $2, 'Suspicious Brute Force', $3, $4, 7, 'SC-7')"#,
    )
    .bind(case_id)
    .bind(project_id)
    .bind(case_status_id)
    .bind(case_priority_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybookRun"
           ("_id", "version", "projectId", "securityCaseId", "playbookName",
            "status", "steps", "stepResults", "currentStepIndex", "triggeredByUserId")
           VALUES ($1, 1, $2, $3, 'Block Attacker', 'Waiting for Approval', $4, $5, 0, $6)"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(case_id)
    .bind(json!([{
        "id": "step-1",
        "action": "Block IP on WAF",
        "requiresApproval": true,
        "config": {}
    }]))
    .bind(json!([{
        "stepId": "step-1",
        "action": "Block IP on WAF",
        "status": "Waiting for Approval",
        "targets": [
            { "value": "198.51.100.7", "reason": "Threat Intel", "state": "Proposed" },
            { "value": "198.51.100.8", "reason": "On the Case", "state": "Proposed" }
        ]
    }]))
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationRule"
           ("_id", "version", "projectId", "name", "workspaceType", "eventType", "notificationRule")
           VALUES ($1, 1, $2, 'Sec Approvals', 'Slack', 'Security Case', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({
        "shouldPostToExistingChannel": true,
        "existingChannelNames": "sec-ops",
        "shouldPostWhenSecurityPlaybookApprovalRequested": true,
        "filters": [],
        "filterCondition": "All"
    }))
    .execute(&pool)
    .await?;

    let approval = PlaybookApproval {
        project_id: project_id.to_string(),
        run_id: run_id.to_string(),
        step_index: 0,
    };
    let rendered = messaging
        .render_playbook_approval(&approval, &["en", "de"])
        .await
        .ok_or("expected rendered playbook approval")?;
    let languages: Vec<&str> = rendered
        .direct_messages
        .iter()
        .map(|message| message.language.as_str())
        .collect();
    assert_eq!(languages, ["en", "de"]);
    assert!(rendered
        .direct_messages
        .iter()
        .all(|message| !message.slack_blocks.is_empty()));
    assert_eq!(rendered.email.targets.len(), 2);

    let kept = messaging.post_playbook_approval(&approval).await;
    assert_eq!(kept, 1);

    // Move run to Completed and refresh kept approval posts in place!
    sqlx::query(
        r#"UPDATE "SecurityPlaybookRun"
           SET "status" = 'Completed',
               "stepResults" = '[{"stepId":"step-1","action":"Block IP on WAF","status":"Completed","targets":[{"value":"198.51.100.7","reason":"Threat Intel","state":"Done"}]}]'::jsonb
           WHERE "_id" = $1"#,
    )
    .bind(run_id)
    .execute(&pool)
    .await?;
    messaging
        .refresh_playbook_approvals(&project_id.to_string(), &run_id.to_string())
        .await;

    // refresh_kept_message_blocks edits the kept live message with replacement blocks.
    messaging
        .refresh_kept_message_blocks(
            &project_id.to_string(),
            &rendered.direct_messages[0].message_key,
            &[WorkspaceMessageBlocks::Markdown {
                text: "Updated approval status".into(),
                workspaces: vec![WorkspaceType::Slack],
            }],
        )
        .await;

    // Exercise post_message with CreatedCard on an Incident (covers card_lines.rs!).
    let st_id = Uuid::new_v4();
    let sev_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Investigating', $3, '#ffaa00', 1, true)"#,
    )
    .bind(st_id)
    .bind(project_id)
    .bind(format!("st-{}", st_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1)"#,
    )
    .bind(sev_id)
    .bind(project_id)
    .bind(format!("sev-{}", sev_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "description", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber")
           VALUES ($1, 1, $2, 'API Latency Spike', 'p99 > 2s', $3, $4, $5, 9)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(format!("inc-{}", inc_id.simple()))
    .bind(st_id)
    .bind(sev_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationRule"
           ("_id", "version", "projectId", "name", "workspaceType", "eventType", "notificationRule")
           VALUES ($1, 1, $2, 'Inc Rule', 'Slack', 'Incident', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({
        "shouldPostToExistingChannel": true,
        "existingChannelNames": "sec-ops",
        "filters": [],
        "filterCondition": "All"
    }))
    .execute(&pool)
    .await?;

    let mut card_msg = WorkspaceMessage::new(
        WorkspaceRecord::new(
            project_id.to_string(),
            WorkspaceEventType::Incident,
            inc_id.to_string(),
        ),
        "Incident opened",
    );
    card_msg.blocks = vec![WorkspaceMessageBlocks::CreatedCard];
    card_msg.keep_posts_as = Some(format!("IncidentCreated:{inc_id}"));
    let posted_cards = messaging.post_message(&card_msg).await;
    assert!(!posted_cards.is_empty());

    // Refresh announcement card & channel topic cleanly.
    messaging.refresh_announcement_card(&card_msg.record).await;
    messaging.refresh_channel_topic(&card_msg.record).await;

    server.abort();
    Ok(())
}

/// A tag in Microsoft Teams that follows only another team's schedule is refused to somebody who
/// changes only their own team's: picked from the list, before Teams is asked for anything, and
/// typed by its name, which takes the team's tags to find, before anything is changed there.
#[tokio::test]
async fn a_tag_of_another_teams_schedule_is_refused_before_teams_is_changed_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (origin, mock, server) = start_mock().await?;
    mock.lock().teams_tags = vec![json!({
        "id": "TAG_CHECKOUT", "displayName": "Checkout on-call", "memberCount": 1
    })];
    let [project, person, label, payments, checkout, tag] = [(); 6].map(|()| Uuid::new_v4());
    let connection = json!({
        "tenantId": TENANT_ID,
        "botId": "teams-cid",
        "installedTeams": {
            "19:shop@thread.tacv2": {
                "graphTeamId": TEAM_ID,
                "teamsThreadId": "19:shop@thread.tacv2",
                "name": "Shop",
                "serviceUrl": origin
            }
        },
        "availableTeams": { TEAM_ID: { "id": TEAM_ID, "name": "Shop" } }
    });
    for sql in [
        format!(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ('{project}', 1, 'Shop', '{project}')"#
        ),
        format!(
            r##"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                VALUES ('{label}', 1, '{project}', 'Payments', 'payments', '#000000')"##
        ),
        format!(
            r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{payments}', 1, '{project}', 'Payments Primary', 'payments'),
                      ('{checkout}', 1, '{project}', 'Checkout Primary', 'checkout')"#
        ),
        format!(
            r#"INSERT INTO "OnCallDutyPolicyScheduleLabel" ("onCallDutyPolicyScheduleId", "labelId")
               VALUES ('{payments}', '{label}')"#
        ),
        format!(
            r#"INSERT INTO "WorkspaceProjectAuthToken" ("_id", "version", "projectId", "workspaceType",
                   "workspaceProjectId", "authToken", "miscData", "createdByActorType")
               VALUES (gen_random_uuid(), 1, '{project}', 'MicrosoftTeams', '{TENANT_ID}',
                   'teams-tok', '{connection}'::jsonb, 'System')"#
        ),
        format!(
            r#"INSERT INTO "WorkspaceUserGroup" ("_id", "version", "projectId", "workspaceType",
                   "workspaceGroupId", "workspaceTeamId", "name")
               VALUES ('{tag}', 1, '{project}', 'MicrosoftTeams', 'TAG_CHECKOUT', '{TEAM_ID}',
                   'Checkout on-call')"#
        ),
        format!(
            r#"INSERT INTO "WorkspaceUserGroupOnCallDutyPolicySchedule"
                   ("workspaceUserGroupId", "onCallDutyPolicyScheduleId")
               VALUES ('{tag}', '{checkout}')"#
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await?;
    }
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let mut teams_client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    teams_client.sign_in_origin_override = Some(origin.clone());
    teams_client.graph_origin_override = Some(origin);
    let teams_app = TeamsAppCredentials {
        client_id: Some("teams-cid".into()),
        client_secret: Some("teams-sec".into()),
        tenant_id: Some(TENANT_ID.into()),
    };
    let engine =
        WorkspaceUserGroupSync::new(pool.clone(), service).with_teams(teams_client, teams_app);
    let manager = WorkspaceUserGroupManager::new(&engine);
    // Reads every schedule, and changes those with the label.
    let mut props = owner_props(project, person);
    if let Some(held) = props
        .user_tenant_access_permission
        .get_mut(&project.to_string())
    {
        held.permissions = vec![
            UserPermission::allow("OnCallViewer"),
            UserPermission {
                label_ids: vec![label.to_string()],
                ..UserPermission::allow("OnCallMember")
            },
        ];
    }

    for (workspace_group_id, tag_name) in [
        (Some("TAG_CHECKOUT"), None),
        (None, Some("checkout ON-CALL")),
    ] {
        mock.lock().calls.clear();
        let request = ConnectRequest {
            on_call_duty_policy_schedule_id: payments.to_string(),
            workspace_type: Some(GroupWorkspace::MicrosoftTeams),
            workspace_team_id: Some(TEAM_ID.into()),
            workspace_group_id: workspace_group_id.map(str::to_string),
            tag_name: tag_name.map(str::to_string),
            ..ConnectRequest::default()
        };
        let refused = manager.connect(&request, project, &props).await;
        let refused = refused.err().map(|error| (error.code(), error.message()));
        let words = "This user group follows on-call schedules that you do not have permission to change. Ask a project admin to make this change.";
        assert_eq!(
            refused,
            Some((ExceptionCode::NotAuthorizedException, words.to_string()))
        );
        let calls = mock.lock().calls.clone();
        if workspace_group_id.is_some() {
            assert!(calls.is_empty(), "{calls:?}");
        }
        let changes =
            |(method, path): &(String, String)| method != "GET" && !path.ends_with("/token");
        assert!(!calls.iter().any(changes), "{calls:?}");
    }
    let follows: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "onCallDutyPolicyScheduleId" FROM "WorkspaceUserGroupOnCallDutyPolicySchedule""#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(follows, [checkout]);
    server.abort();
    Ok(())
}
