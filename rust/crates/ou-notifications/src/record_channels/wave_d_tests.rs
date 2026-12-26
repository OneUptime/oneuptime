use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::http::StatusCode;
use axum::routing::any;
use axum::{Json, Router};
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, SloChanges, WorkspaceEventType, WorkspaceMessage,
    WorkspaceMessageBlocks, WorkspaceRecord, WorkspaceRecordChannel, WorkspaceType,
};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use uuid::Uuid;

use super::held;
use super::live::{
    announcement_key, blocks_json, blocks_of, content_hash, find, insert, topic_key, NewKept,
};
use super::message_json;
use super::people::{add_on_call, invited_by, users_in_teams};
use super::reads::Connection;
use super::record::{owner_ids_for, store_channels, RecordFacts};
use super::rule::ChannelRule;
use super::rule_test::{test_rule, RuleTestError};
use super::RecordChannels;
use crate::slack::SlackClient;
use crate::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use crate::workspace_bot_posts::{PostBlock, PostedThread, TeamsAppCredentials, WorkspaceBotPosts};
use crate::workspace_connection::ProjectAuth;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[test]
fn pure_helpers_blocks_keys_message_json_and_names_cache() {
    // live::announcement_key & topic_key across all event types
    for (ev, expected) in [
        (WorkspaceEventType::Incident, Some("incident")),
        (WorkspaceEventType::Alert, Some("alert")),
        (
            WorkspaceEventType::IncidentEpisode,
            Some("incident-episode"),
        ),
        (WorkspaceEventType::AlertEpisode, Some("alert-episode")),
        (
            WorkspaceEventType::ScheduledMaintenance,
            Some("scheduled-maintenance"),
        ),
        (WorkspaceEventType::Monitor, None),
    ] {
        let rec = WorkspaceRecord::new("proj", ev, "ABC-123");
        let a_key = announcement_key(&rec);
        let t_key = topic_key(&rec);
        match expected {
            Some(word) => {
                assert_eq!(
                    a_key.as_deref(),
                    Some(format!("RecordAnnouncement:{word}:abc-123").as_str())
                );
                assert_eq!(
                    t_key.as_deref(),
                    Some(format!("ChannelTopic:{word}:abc-123").as_str())
                );
            }
            None => {
                assert!(a_key.is_none());
                assert!(t_key.is_none());
            }
        }
    }

    // live::blocks_json & blocks_of round-trip including Header, Divider, LinkButton
    let blocks = vec![
        PostBlock::Header("Head".to_owned()),
        PostBlock::Markdown("Body".to_owned()),
        PostBlock::Context("Ctx".to_owned()),
        PostBlock::Divider,
        PostBlock::LinkButton {
            title: "Open".to_owned(),
            action_id: "open-1".to_owned(),
            url: "https://example.test/1".to_owned(),
        },
    ];
    let encoded = blocks_json(&blocks);
    assert_eq!(encoded.as_array().map(Vec::len), Some(5));
    let decoded = blocks_of(Some(&encoded));
    assert_eq!(decoded.len(), 4);
    assert!(!content_hash(&blocks).is_empty());

    // message_json::from_json with appendedBlocks (markdown, context, buttons, unknown) and legacy buttonRows
    let rec_json = json!({
        "projectId": "p-1",
        "eventType": "Incident",
        "recordId": "i-1",
        "markdown": "hi",
        "sloChanges": { "policyChanges": ["Breached"], "statusChange": "Critical" },
        "appendedBlocks": [
            { "kind": "markdown", "text": "extra md", "workspaces": ["Slack", "Matrix"] },
            { "kind": "context", "text": "extra ctx", "workspaces": [WorkspaceType::MicrosoftTeams.as_str()] },
            { "kind": "buttons", "buttons": [{ "title": "Ack", "value": "i-1", "actionId": "ack", "url": "https://x" }] },
            { "kind": "unknown", "text": "ignored" }
        ]
    });
    let parsed = message_json::from_json(&rec_json);
    assert!(parsed.is_some());
    if let Some(msg) = parsed {
        assert_eq!(msg.blocks.len(), 3);
        assert!(matches!(
            msg.blocks[0],
            WorkspaceMessageBlocks::Markdown { .. }
        ));
        assert!(matches!(
            msg.blocks[1],
            WorkspaceMessageBlocks::Context { .. }
        ));
        assert!(matches!(msg.blocks[2], WorkspaceMessageBlocks::Buttons(_)));
    }

    let legacy_json = json!({
        "projectId": "p-1",
        "eventType": "Incident",
        "recordId": "i-1",
        "markdown": "legacy",
        "buttonRows": [
            [{ "title": "Resolve", "value": "i-1", "actionId": "res" }]
        ]
    });
    let parsed_legacy = message_json::from_json(&legacy_json);
    assert!(parsed_legacy.is_some_and(|m| m.blocks.len() == 1));

    // people::add_on_call deduplication
    let u1 = Uuid::new_v4();
    let u2 = Uuid::new_v4();
    let mut list: Vec<(Uuid, Vec<String>)> = Vec::new();
    add_on_call(&mut list, u1, ["Primary".to_owned(), "  ".to_owned()]);
    add_on_call(&mut list, u1, ["Primary".to_owned(), "Backup".to_owned()]);
    add_on_call(&mut list, u2, ["Primary".to_owned()]);
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].1, vec!["Primary", "Backup"]);
}

#[tokio::test]
async fn record_channels_pg_held_live_record_people_lead_invite_topic_archive_and_video_calls(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    // Mock Slack/Matrix server controllable via atomic mode
    let slack_mode = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route(
            "/slack/{method}",
            any({
                let slack_mode = Arc::clone(&slack_mode);
                move |axum::extract::Path(method): axum::extract::Path<String>| {
                    let slack_mode = Arc::clone(&slack_mode);
                    async move {
                        let m = slack_mode.load(Ordering::SeqCst);
                        match method.as_str() {
                            "users.info" => (
                                StatusCode::OK,
                                Json(json!({ "ok": false, "error": "user_not_found" })),
                            ),
                            "users.lookupByEmail" => (
                                StatusCode::OK,
                                Json(json!({ "ok": false, "error": "users_not_found" })),
                            ),
                            "conversations.setTopic" => (
                                StatusCode::OK,
                                Json(json!({ "ok": false, "error": "not_in_channel" })),
                            ),
                            "conversations.archive" => (
                                StatusCode::OK,
                                Json(json!({ "ok": false, "error": "cant_archive_general" })),
                            ),
                            "chat.update" => (
                                StatusCode::OK,
                                Json(json!({ "ok": false, "error": "message_not_found" })),
                            ),
                            "chat.postMessage" => {
                                if m == 1 {
                                    (
                                        StatusCode::OK,
                                        Json(json!({ "ok": false, "error": "channel_not_found" })),
                                    )
                                } else {
                                    (
                                        StatusCode::OK,
                                        Json(json!({ "ok": true, "channel": "C11111111", "ts": "1700000001.000100" })),
                                    )
                                }
                            }
                            "conversations.create" => match m {
                                2 => (
                                    StatusCode::OK,
                                    Json(json!({ "ok": false, "error": "invalid_auth" })),
                                ),
                                3 => (
                                    StatusCode::OK,
                                    Json(json!({ "ok": false, "error": "restricted_action" })),
                                ),
                                _ => (
                                    StatusCode::OK,
                                    Json(json!({ "ok": true, "channel": { "id": "CNEW12345", "name": "test-chan" } })),
                                ),
                            },
                            "conversations.invite" => (
                                StatusCode::OK,
                                Json(json!({ "ok": false, "error": "cant_invite_self" })),
                            ),
                            "conversations.list" => (
                                StatusCode::OK,
                                Json(json!({
                                    "ok": true,
                                    "channels": [{ "id": "CEXIST111", "name": "ops-alerts", "is_archived": false }]
                                })),
                            ),
                            _ => (StatusCode::OK, Json(json!({ "ok": true }))),
                        }
                    }
                }
            }),
        )
        .route(
            "/{tenant}/oauth2/v2.0/token",
            any(|| async {
                (
                    StatusCode::OK,
                    Json(json!({ "access_token": "bot-tok", "expires_in": 3600 })),
                )
            }),
        )
        .fallback(any(|| async {
            (
                StatusCode::NOT_FOUND,
                Json(json!({ "errcode": "M_NOT_FOUND", "error": "Room not found" })),
            )
        }));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let secret = "0123456789abcdef0123456789abcdef";
    let svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: secret.to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    let ssrf = SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    let posts = WorkspaceBotPosts::new(pool.clone(), Arc::clone(&svc))
        .with_slack_client(SlackClient::new(format!("{base}/slack"), false))
        .with_teams_client(MicrosoftTeamsClient::new(
            MicrosoftTeamsCloud::Commercial,
            false,
        ))
        .with_teams_app(TeamsAppCredentials {
            client_id: Some("t-cid".to_owned()),
            client_secret: Some("t-csec".to_owned()),
            tenant_id: None,
        })
        .with_ssrf_policy(ssrf);
    let rc = RecordChannels::new(
        pool.clone(),
        Arc::clone(&svc),
        posts.clone(),
        "https://app.test",
    );
    assert!(format!("{rc:?}").contains("RecordChannels"));

    // Seed Project, Users, Team, TeamMember, WorkspaceProjectAuthToken, WorkspaceUserAuthToken
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'RC WaveD', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project_id)
    .bind(format!("rc-wd-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let u1 = Uuid::new_v4();
    let u2 = Uuid::new_v4();
    let u3 = Uuid::new_v4();
    let u_nameless = Uuid::new_v4();
    for (uid, name, email) in [
        (u1, Some("Alice"), "alice@rc.test"),
        (u2, Some("Bob"), "bob@rc.test"),
        (u3, Some("Cara"), "cara@rc.test"),
        (u_nameless, None, "anon@rc.test"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
        )
        .bind(uid)
        .bind(name)
        .bind(email)
        .bind(format!("u-{}", uid.simple()))
        .execute(&pool)
        .await?;
    }
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Ops', $3, NOW(), NOW(), 1)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("team-{}", team_id.simple()))
    .execute(&pool)
    .await?;
    for uid in [u1, u2, u3, u_nameless] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(uid)
        .execute(&pool)
        .await?;
    }

    // 1. held.rs: missing-table error branches + empty-id None branches + real ou_jobs row waiting/not-waiting
    let empty_rec = WorkspaceRecord::new(
        project_id.to_string(),
        WorkspaceEventType::ServiceLevelObjective,
        "slo-1",
    );
    let mon_rec = WorkspaceRecord::new(
        project_id.to_string(),
        WorkspaceEventType::Monitor,
        Uuid::new_v4().to_string(),
    );
    let inc_id = Uuid::new_v4();
    let inc_rec = WorkspaceRecord::new(
        project_id.to_string(),
        WorkspaceEventType::Incident,
        inc_id.to_string(),
    );
    // Whether a message has to wait cannot be told while the jobs cannot be read (#18848).
    sqlx::query("DROP TABLE ou_jobs").execute(&pool).await?;
    assert!(held::is_waiting(&pool, &inc_rec).await.is_err());
    let about = |record: &WorkspaceRecord| WorkspaceMessage::new(record.clone(), "m");
    assert!(held::keep(&pool, &about(&inc_rec)).await.is_err());
    // A record without an id has no follow-up job.
    assert!(!held::is_waiting(&pool, &empty_rec).await?);

    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    assert!(!held::is_waiting(&pool, &inc_rec).await?);
    assert!(!held::keep(&pool, &about(&inc_rec)).await?);
    let line = held::owed_line(&inc_rec);
    assert_eq!(held::next(&pool, &line).await?, held::Next::Nothing);
    held::take(&pool, &line).await?;
    let follow_key = ou_db_pg::workspace_messaging::record_created_follow_up_key(&inc_rec)
        .ok_or("expected follow up key")?;
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "idempotency_key", "payload", "status")
           VALUES ($1, $2, '{"isAnnounced": false}'::jsonb, 'queued')"#,
    )
    .bind(ou_db_pg::workspace_messaging::RECORD_FOLLOW_UP_QUEUE)
    .bind(&follow_key)
    .execute(&pool)
    .await?;
    assert!(held::is_waiting(&pool, &inc_rec).await?);

    // 2. record.rs: Alert, IncidentEpisode, AlertEpisode, ScheduledMaintenance, SecurityHunt, SLO
    assert!(RecordFacts::read(
        &pool,
        &WorkspaceRecord::new("bad", WorkspaceEventType::Incident, "bad")
    )
    .await?
    .is_none());
    store_channels(&pool, &mon_rec, &[]).await?;
    store_channels(
        &pool,
        &WorkspaceRecord::new(
            project_id.to_string(),
            WorkspaceEventType::Incident,
            "not-a-uuid",
        ),
        &[],
    )
    .await?;

    // Monitor + Alert + AlertOwnerUser + AlertEpisode + AlertEpisodeOwnerTeam + Incident + IncidentEpisode + IncidentEpisodeRoleMember + ScheduledMaintenance + SecurityHunt + SLO
    let mon_status_id = Uuid::new_v4();
    let mon_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Operational', 'operational', '#00ff00', 1, NOW(), NOW(), 1)"#,
    )
    .bind(mon_status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'API', $3, 'Website', $4, NOW(), NOW(), 1)"#,
    )
    .bind(mon_id)
    .bind(project_id)
    .bind(format!("mon-{}", mon_id.simple()))
    .bind(mon_status_id)
    .execute(&pool)
    .await?;

    let a_sev = Uuid::new_v4();
    let a_state = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let a_ep_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'High', 'high', '#f00', 1, NOW(), NOW(), 1)"#,
    )
    .bind(a_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Open', '#f00', 1, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(a_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "projectId", "title", "currentAlertStateId", "alertSeverityId", "monitorId", "alertNumber", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'CPU spike', $3, $4, $5, 42, NOW(), NOW(), 1)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(a_state)
    .bind(a_sev)
    .bind(mon_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertOwnerUser" ("_id", "projectId", "alertId", "userId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(alert_id)
    .bind(u1)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertEpisode" ("_id", "projectId", "title", "currentAlertStateId", "alertSeverityId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Alert Ep', $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(a_ep_id)
    .bind(project_id)
    .bind(a_state)
    .bind(a_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertEpisodeOwnerTeam" ("_id", "projectId", "alertEpisodeId", "teamId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(a_ep_id)
    .bind(team_id)
    .execute(&pool)
    .await?;

    let i_sev = Uuid::new_v4();
    let i_state = Uuid::new_v4();
    let i_ep_id = Uuid::new_v4();
    let role_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Sev1', 'sev1', '#f00', 1, NOW(), NOW(), 1)"#,
    )
    .bind(i_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Investigating', 'inv', '#f00', 1, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(i_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Outage', $3, $4, $5, NOW(), NOW(), 1)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(format!("inc-{}", inc_id.simple()))
    .bind(i_state)
    .bind(i_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", "projectId", "title", "currentIncidentStateId", "incidentSeverityId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Inc Ep', $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(i_ep_id)
    .bind(project_id)
    .bind(i_state)
    .bind(i_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentRole" ("_id", "projectId", "name", "slug", "color", "isPrimaryRole", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Commander', 'commander', '#000', TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(role_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentEpisodeRoleMember" ("_id", "projectId", "incidentEpisodeId", "incidentRoleId", "userId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(i_ep_id)
    .bind(role_id)
    .bind(u1)
    .execute(&pool)
    .await?;

    let maint_state = Uuid::new_v4();
    let maint_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "projectId", "name", "slug", "color", "order", "isScheduledState", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Scheduled', 'sched', '#00f', 1, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(maint_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance" ("_id", "projectId", "title", "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'DB Upgrade', $3, $4, NOW(), NOW() + INTERVAL '1 hour', NOW(), NOW(), 1)"#,
    )
    .bind(maint_id)
    .bind(project_id)
    .bind(format!("maint-{}", maint_id.simple()))
    .bind(maint_state)
    .execute(&pool)
    .await?;

    let hunt_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityHunt" ("_id", "projectId", "name", "schedule", "timeRange", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Hunt 1', 'Manual', '24h', NOW(), NOW(), 1)"#,
    )
    .bind(hunt_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let slo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" ("_id", "projectId", "name", "slug", "targetPercentage", "atRiskThresholdPercentage", "windowDays", "windowType", "sliType", "sloStatus", "deploymentsAllowed", "multiMonitorMode", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'API Availability', $3, 99.9, 99.5, 30, 'Rolling', 'Availability', 'Healthy', TRUE, 'Any', NOW(), NOW(), 1)"#,
    )
    .bind(slo_id)
    .bind(project_id)
    .bind(format!("slo-{}", slo_id.simple()))
    .execute(&pool)
    .await?;

    // Read RecordFacts & evaluate values() across all 6 event types!
    for (ev, rid) in [
        (WorkspaceEventType::Alert, alert_id),
        (WorkspaceEventType::IncidentEpisode, i_ep_id),
        (WorkspaceEventType::AlertEpisode, a_ep_id),
        (WorkspaceEventType::ScheduledMaintenance, maint_id),
        (WorkspaceEventType::SecurityHunt, hunt_id),
        (WorkspaceEventType::ServiceLevelObjective, slo_id),
    ] {
        let mut rec = WorkspaceRecord::new(project_id.to_string(), ev, rid.to_string());
        if ev == WorkspaceEventType::ServiceLevelObjective {
            rec.slo_changes = SloChanges {
                policy_changes: vec!["Breached".to_owned()],
                status_change: Some("Warning".to_owned()),
            };
        }
        let facts = RecordFacts::read(&pool, &rec)
            .await?
            .ok_or("expected RecordFacts")?;
        let owner_rule = ChannelRule {
            id: Uuid::new_v4().to_string(),
            name: "Owner Filter".to_owned(),
            workspace_type: WorkspaceType::Slack,
            event_type: ev,
            is_broken: false,
            json: json!({
                "filters": [{ "checkOn": "Alert Owner", "filterType": "Contains", "value": u1.to_string() }]
            }),
        };
        let owners = owner_ids_for(&pool, &rec, &[owner_rule]).await?;
        let vals = facts.values(&rec, owners);
        assert!(!vals.is_empty());
        let _ = facts.number_text();
        let _ = facts.display_name();
    }

    // 3. people.rs: users_in_teams + invited_by for IncidentEpisode & Alert OnCall
    assert_eq!(users_in_teams(&pool, &[team_id]).await?.len(), 4);
    let policy_id = Uuid::new_v4();
    let exec_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Primary', $3, NOW(), NOW(), 1)"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(format!("pol-{}", policy_id.simple()))
    .execute(&pool)
    .await?;
    let timeline_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "projectId", "onCallDutyPolicyId", "status", "statusMessage", "userNotificationEventType", "isObserverPage", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'Started', 'Started', 'AlertCreated', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(exec_id)
    .bind(project_id)
    .bind(policy_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId", "status", "statusMessage", "userNotificationEventType", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, 'Started', 'Started', 'AlertCreated', NOW(), NOW(), 1)"#,
    )
    .bind(timeline_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(exec_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId", "triggeredByAlertId", "status", "statusMessage", "userNotificationEventType", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $7, $5, $6, 'Started', 'Started', 'AlertCreated', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(policy_id)
    .bind(exec_id)
    .bind(u2)
    .bind(alert_id)
    .bind(timeline_id)
    .execute(&pool)
    .await?;

    let alert_rec = WorkspaceRecord::new(
        project_id.to_string(),
        WorkspaceEventType::Alert,
        alert_id.to_string(),
    );
    let iep_rec = WorkspaceRecord::new(
        project_id.to_string(),
        WorkspaceEventType::IncidentEpisode,
        i_ep_id.to_string(),
    );
    let rule_for_invites = ChannelRule {
        id: Uuid::new_v4().to_string(),
        name: "Invite Rule".to_owned(),
        workspace_type: WorkspaceType::Slack,
        event_type: WorkspaceEventType::Alert,
        is_broken: false,
        json: json!({
            "shouldInviteOwnersToNewChannel": true,
            "shouldAutomaticallyInviteOnCallUsersToNewChannel": true,
            "inviteTeamsToNewChannel": [team_id],
            "inviteUsersToNewChannel": [u3]
        }),
    };
    let alert_invited = invited_by(&pool, &alert_rec, &rule_for_invites).await;
    assert!(alert_invited.contains(&u1));
    assert!(alert_invited.contains(&u2));
    assert!(alert_invited.contains(&u3));

    for (ev, rec_id) in [
        (WorkspaceEventType::Incident, inc_id),
        (WorkspaceEventType::IncidentEpisode, i_ep_id),
        (WorkspaceEventType::AlertEpisode, Uuid::new_v4()),
    ] {
        let on_call_rule = ChannelRule {
            id: Uuid::new_v4().to_string(),
            name: "OnCall Rule".to_owned(),
            workspace_type: WorkspaceType::Slack,
            event_type: ev,
            is_broken: false,
            json: json!({ "shouldAutomaticallyInviteOnCallUsersToNewChannel": true }),
        };
        let wrec = WorkspaceRecord::new(project_id.to_string(), ev, rec_id.to_string());
        let _ = invited_by(&pool, &wrec, &on_call_rule).await;
    }

    let iep_rule = ChannelRule {
        id: Uuid::new_v4().to_string(),
        name: "IEP Rule".to_owned(),
        workspace_type: WorkspaceType::Slack,
        event_type: WorkspaceEventType::IncidentEpisode,
        is_broken: false,
        json: json!({ "shouldInviteOwnersToNewChannel": true }),
    };
    let iep_invited = invited_by(&pool, &iep_rec, &iep_rule).await;
    assert!(iep_invited.contains(&u1));

    // Connect Slack + Matrix + Mattermost + Teams project tokens (with encrypted authToken)
    for (ws, tok, ws_pid, misc) in [
        (
            "Slack",
            "xoxb-test",
            "T12345678",
            json!({ "teamId": "T12345678", "botUserId": "UBOT12345" }),
        ),
        (
            "Mattermost",
            "mm-tok",
            "mm-team-1",
            json!({ "serverUrl": base }),
        ),
        (
            "Matrix",
            "mx-tok",
            "matrix.test",
            json!({ "homeserverUrl": base }),
        ),
        (
            WorkspaceType::MicrosoftTeams.as_str(),
            "ms-tok",
            "tenant-1",
            json!({ "teamId": "team-1", "serviceUrl": base }),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "WorkspaceProjectAuthToken" ("_id", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, $5, $6, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(ws)
        .bind(ws_pid)
        .bind(ou_crypto::encrypt(tok, secret))
        .bind(misc)
        .execute(&pool)
        .await?;
    }
    // User auth tokens for lead.rs (Mattermost username, Teams displayName, Matrix displayName & fallback, Slack API refusal)
    for (ws, uid, ws_uid, misc) in [
        ("Mattermost", u1, "mm-u1", json!({ "username": "alice_mm" })),
        (
            WorkspaceType::MicrosoftTeams.as_str(),
            u1,
            "ms-u1",
            json!({ "displayName": "Alice Teams" }),
        ),
        (
            "Matrix",
            u1,
            "@alice:matrix.test",
            json!({ "displayName": "Alice Matrix" }),
        ),
        ("Matrix", u2, "@bob:matrix.test", json!({})),
        ("Slack", u1, "U12345678", json!({})),
    ] {
        sqlx::query(
            r#"INSERT INTO "WorkspaceUserAuthToken" ("_id", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken", "miscData", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, $5, $6, $7, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(uid)
        .bind(ws)
        .bind(ws_uid)
        .bind(ou_crypto::encrypt("user-tok", secret))
        .bind(misc)
        .execute(&pool)
        .await?;
    }

    // 4. lead.rs: API key author + workspace names across Mattermost, Teams, Matrix (displayName + raw), Slack (error fallback)
    let mut api_msg = WorkspaceMessage::new(alert_rec.clone(), "updated");
    api_msg.author_api_key_name = Some("Deploy Key".to_owned());
    let dummy_conn = |ws: WorkspaceType| Connection {
        workspace_type: ws,
        auth: ProjectAuth {
            id: Some(Uuid::new_v4()),
            auth_token: "tok".to_owned(),
            auth_token_expires_at: None,
            workspace_project_id: "T12345678".to_owned(),
            misc_data: json!({}),
            is_broken: false,
        },
    };
    assert!(rc
        .author_of(&api_msg, &dummy_conn(WorkspaceType::Slack))
        .await
        .contains("(API key)"));

    let mut u1_msg = WorkspaceMessage::new(alert_rec.clone(), "updated");
    u1_msg.author_user_id = Some(u1.to_string());
    assert!(rc
        .author_of(&u1_msg, &dummy_conn(WorkspaceType::Mattermost))
        .await
        .contains("alice_mm"));
    assert!(rc
        .author_of(&u1_msg, &dummy_conn(WorkspaceType::MicrosoftTeams))
        .await
        .contains("Alice Teams"));
    assert!(rc
        .author_of(&u1_msg, &dummy_conn(WorkspaceType::Matrix))
        .await
        .contains("Alice Matrix"));
    let mut u2_msg = WorkspaceMessage::new(alert_rec.clone(), "updated");
    u2_msg.author_user_id = Some(u2.to_string());
    assert!(rc
        .author_of(&u2_msg, &dummy_conn(WorkspaceType::Matrix))
        .await
        .contains("@bob:matrix.test"));
    // Slack users.info returns error -> falls back to Dashboard user name!
    let slack_author = rc
        .author_of(&u1_msg, &dummy_conn(WorkspaceType::Slack))
        .await;
    assert!(slack_author.contains("Alice"));

    // 5. live.rs: long channel id rejected gracefully, keep_thread_roots (insert + is_thread_gone update + skip), update_kept (hash match data update + workspace refusal)
    let ann_key = announcement_key(&alert_rec).ok_or("ann key")?;
    let long_chan = "C".repeat(520);
    insert(
        &pool,
        NewKept {
            project_id,
            key: &ann_key,
            workspace_type: WorkspaceType::Slack,
            is_chat: false,
            channel_id: &long_chan,
            channel_name: "long",
            team_id: None,
            message_id: "1.1",
            content_hash: "h",
            data: &json!({}),
        },
    )
    .await?;

    let empty_known = HashMap::new();
    rc.keep_thread_roots(
        &alert_rec,
        WorkspaceType::Slack,
        &empty_known,
        &[
            PostedThread {
                channel_id: "C_TR1".to_owned(),
                channel_name: "tr1".to_owned(),
                thread_id: String::new(),
                first_thread_id: None,
                team_id: None,
                is_thread_gone: false,
            },
            PostedThread {
                channel_id: "C_TR2".to_owned(),
                channel_name: "tr2".to_owned(),
                thread_id: "1700.1".to_owned(),
                first_thread_id: Some("1700.0".to_owned()),
                team_id: None,
                is_thread_gone: false,
            },
        ],
    )
    .await;
    let roots = rc.thread_roots(&alert_rec, WorkspaceType::Slack).await;
    assert_eq!(roots.get("C_TR2").map(String::as_str), Some("1700.0"));

    // Now simulate is_thread_gone = true -> updates threadRootMessageId in data!
    rc.keep_thread_roots(
        &alert_rec,
        WorkspaceType::Slack,
        &roots,
        &[PostedThread {
            channel_id: "C_TR2".to_owned(),
            channel_name: "tr2".to_owned(),
            thread_id: "1700.9".to_owned(),
            first_thread_id: None,
            team_id: None,
            is_thread_gone: true,
        }],
    )
    .await;
    let kept_rows = find(&pool, project_id, &ann_key, None).await?;
    let tr2 = kept_rows
        .iter()
        .find(|k| k.channel_id == "C_TR2")
        .ok_or("expected kept C_TR2")?;
    assert_eq!(
        tr2.data.get("threadRootMessageId").and_then(Value::as_str),
        Some("1700.9")
    );

    // update_kept with matching hash but changed data -> saves data without calling Slack;
    // then with changed hash -> calls Slack chat.update which refuses -> logs error and returns Ok(())!
    let unchanged_blocks = vec![PostBlock::Markdown("same".to_owned())];
    let unchanged_hash = content_hash(&unchanged_blocks);
    insert(
        &pool,
        NewKept {
            project_id,
            key: &ann_key,
            workspace_type: WorkspaceType::Slack,
            is_chat: false,
            channel_id: "C_SAME",
            channel_name: "same",
            team_id: None,
            message_id: "1700.5",
            content_hash: &unchanged_hash,
            data: &json!({}),
        },
    )
    .await?;
    let kept_same = find(&pool, project_id, &ann_key, None)
        .await?
        .into_iter()
        .find(|k| k.channel_id == "C_SAME")
        .ok_or("expected kept C_SAME")?;
    rc.update_kept(
        project_id,
        &dummy_conn(WorkspaceType::Slack),
        &kept_same,
        &unchanged_blocks,
        None,
        &json!({ "threadRootMessageId": "1700.9", "extra": 1 }),
    )
    .await?;
    rc.update_kept(
        project_id,
        &dummy_conn(WorkspaceType::Slack),
        &kept_same,
        &[PostBlock::Markdown("changed".to_owned())],
        None,
        &json!({}),
    )
    .await?;

    // 6. invite.rs + post.rs + topic.rs: invite_teams, note_not_added (3+ users + nameless), archive (Teams skip + Slack error), IncidentEpisode topic
    let slack_chan = WorkspaceRecordChannel::new(WorkspaceType::Slack, "C_ALERT1", "alert-1");
    let teams_chan =
        WorkspaceRecordChannel::new(WorkspaceType::MicrosoftTeams, "19:abc", "alert-teams");
    store_channels(&pool, &alert_rec, &[slack_chan.clone(), teams_chan.clone()]).await?;
    store_channels(&pool, &iep_rec, std::slice::from_ref(&slack_chan)).await?;

    rc.invite_teams(&alert_rec, &[team_id]).await;
    let not_added = vec![ChannelMembersNotAdded::new(
        WorkspaceType::Slack,
        vec![slack_chan.clone()],
        vec![
            u1.to_string(),
            u2.to_string(),
            u3.to_string(),
            u_nameless.to_string(),
        ],
    )];
    let connections = rc.connections(&alert_rec.project_id).await?;
    rc.note_not_added(&connections, &alert_rec, &not_added)
        .await;
    rc.archive(&alert_rec, "Resolved!").await;
    rc.refresh_topic(&iep_rec).await?;

    // 7. video_calls.rs: Slack huddle on non-Slack rule, Slack huddle with no channel, Slack huddle on Alert with created channel, and connection call on Alert
    let rule_non_slack = Uuid::new_v4();
    let rule_no_chan = Uuid::new_v4();
    let rule_huddle_ok = Uuid::new_v4();
    let rule_bad_conn = Uuid::new_v4();
    for (rid, ws, name, cfg) in [
        (
            rule_non_slack,
            WorkspaceType::MicrosoftTeams.as_str(),
            "Bad Huddle WS",
            json!({
                "shouldStartVideoCall": true,
                "videoCallSource": "SlackHuddle",
                "filters": [],
                "filterCondition": "All"
            }),
        ),
        (
            rule_no_chan,
            "Slack",
            "No Chan Huddle",
            json!({
                "shouldStartVideoCall": true,
                "videoCallSource": "SlackHuddle",
                "filters": [],
                "filterCondition": "All"
            }),
        ),
        (
            rule_huddle_ok,
            "Slack",
            "Alert Created Chan Huddle",
            json!({
                "shouldStartVideoCall": true,
                "videoCallSource": "SlackHuddle",
                "filters": [],
                "filterCondition": "All"
            }),
        ),
        (
            rule_bad_conn,
            "Slack",
            "Alert Bad Conn",
            json!({
                "shouldStartVideoCall": true,
                "videoCallSource": Uuid::new_v4().to_string(),
                "filters": [],
                "filterCondition": "All"
            }),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "WorkspaceNotificationRule"
               ("_id", "projectId", "name", "workspaceType", "eventType", "notificationRule", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, 'Alert', $5, NOW(), NOW(), 1)"#,
        )
        .bind(rid)
        .bind(project_id)
        .bind(name)
        .bind(ws)
        .bind(cfg)
        .execute(&pool)
        .await?;
    }
    let mut rule_owned_chan =
        WorkspaceRecordChannel::new(WorkspaceType::Slack, "C_HUDDLE1", "huddle-chan");
    rule_owned_chan.notification_rule_ids = vec![rule_huddle_ok.to_string()];
    store_channels(&pool, &alert_rec, &[rule_owned_chan]).await?;
    assert_eq!(rc.start_video_calls_for_record(&alert_rec).await, Ok(()));

    // 8. rule_test.rs: test_rule error paths (create channel invalid_auth / restricted_action, invite fail,
    //    existing channel not found Slack & Matrix, post fail, Teams chat empty / gone)
    let insert_rule = |id: Uuid, ws: &str, cfg: Value| {
        let pool = pool.clone();
        let ws = ws.to_owned();
        async move {
            sqlx::query(
                r#"INSERT INTO "WorkspaceNotificationRule"
                   ("_id", "projectId", "name", "workspaceType", "eventType", "notificationRule", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, 'Test Rule', $3, 'Incident', $4, NOW(), NOW(), 1)"#,
            )
            .bind(id)
            .bind(project_id)
            .bind(ws)
            .bind(cfg)
            .execute(&pool)
            .await?;
            Ok::<_, sqlx::Error>(())
        }
    };

    // Create channel -> workspace_not_added (invalid_auth)
    let r_create = Uuid::new_v4();
    insert_rule(
        r_create,
        "Slack",
        json!({ "shouldCreateNewChannel": true, "newChannelTemplateName": "inc" }),
    )
    .await?;
    // Existing channel found ("ops-alerts") but chat.postMessage fails -> hits rule_test.rs per-channel errors!
    let r_post_fail = Uuid::new_v4();
    insert_rule(
        r_post_fail,
        "Slack",
        json!({ "shouldPostToExistingChannel": true, "existingChannelNames": "ops-alerts" }),
    )
    .await?;
    slack_mode.store(1, Ordering::SeqCst);
    let post_fail_res = test_rule(&posts, &pool, r_post_fail, u1).await;
    assert!(
        matches!(
            &post_fail_res,
            Err(RuleTestError::Refused(msg)) if msg.contains("Failed to send test message to some channels")
        ),
        "expected per-channel post failure, got {post_fail_res:?}"
    );

    // Create channel -> auth refused (invalid_auth)
    slack_mode.store(2, Ordering::SeqCst);
    assert!(matches!(
        test_rule(&posts, &pool, r_create, u1).await,
        Err(RuleTestError::Refused(_))
    ));
    // Create channel -> generic refusal (restricted_action)
    slack_mode.store(3, Ordering::SeqCst);
    assert!(matches!(
        test_rule(&posts, &pool, r_create, u1).await,
        Err(RuleTestError::Refused(msg)) if msg.contains("Cannot create a new channel")
    ));
    // Create channel succeeds -> invite fails!
    slack_mode.store(0, Ordering::SeqCst);
    assert!(matches!(
        test_rule(&posts, &pool, r_create, u1).await,
        Err(RuleTestError::Refused(msg)) if msg.contains("Cannot invite users")
    ));

    // Existing channel not found on Slack & Matrix
    let r_missing_slack = Uuid::new_v4();
    insert_rule(
        r_missing_slack,
        "Slack",
        json!({ "shouldPostToExistingChannel": true, "existingChannelNames": "does-not-exist" }),
    )
    .await?;
    assert!(matches!(
        test_rule(&posts, &pool, r_missing_slack, u1).await,
        Err(RuleTestError::Refused(_))
    ));
    let r_missing_matrix = Uuid::new_v4();
    insert_rule(
        r_missing_matrix,
        "Matrix",
        json!({ "shouldPostToExistingChannel": true, "existingChannelNames": "#missing:matrix.test" }),
    )
    .await?;
    assert!(matches!(
        test_rule(&posts, &pool, r_missing_matrix, u1).await,
        Err(RuleTestError::Refused(_))
    ));

    // Teams chat rule: no chats selected, chat gone from DB, and connected chat post refused!
    let r_teams_empty_chat = Uuid::new_v4();
    insert_rule(
        r_teams_empty_chat,
        WorkspaceType::MicrosoftTeams.as_str(),
        json!({ "shouldPostToExistingChat": true, "existingChatIds": [] }),
    )
    .await?;
    assert!(matches!(
        test_rule(&posts, &pool, r_teams_empty_chat, u1).await,
        Err(RuleTestError::Refused(msg)) if msg.contains("No Microsoft Teams chats")
    ));
    let r_teams_gone_chat = Uuid::new_v4();
    insert_rule(
        r_teams_gone_chat,
        WorkspaceType::MicrosoftTeams.as_str(),
        json!({ "shouldPostToExistingChat": true, "existingChatIds": ["19:gone-chat@thread.v2"] }),
    )
    .await?;
    assert!(matches!(
        test_rule(&posts, &pool, r_teams_gone_chat, u1).await,
        Err(RuleTestError::Refused(msg)) if msg.contains("no longer connected")
    ));
    // Seed a connected Teams chat pointing at mock serviceUrl (which returns 404 -> per-chat error!)
    sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken"
           SET "miscData" = $1
           WHERE "projectId" = $2 AND "workspaceType" = 'MicrosoftTeams'"#,
    )
    .bind(json!({
        "teamId": "team-1",
        "serviceUrl": base,
        "availableChats": {
            "19:live-chat@thread.v2": {
                "id": "19:live-chat@thread.v2",
                "name": "Ops Chat",
                "serviceUrl": base
            }
        }
    }))
    .bind(project_id)
    .execute(&pool)
    .await?;
    let r_teams_chat_fail = Uuid::new_v4();
    insert_rule(
        r_teams_chat_fail,
        WorkspaceType::MicrosoftTeams.as_str(),
        json!({ "shouldPostToExistingChat": true, "existingChatIds": ["19:live-chat@thread.v2"] }),
    )
    .await?;
    let mut teams_client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    teams_client.sign_in_origin_override = Some(base.clone());
    teams_client.graph_origin_override = Some(base.clone());
    let teams_chat_posts = WorkspaceBotPosts::new(pool.clone(), Arc::clone(&svc))
        .with_teams_client(teams_client)
        .with_teams_app(TeamsAppCredentials {
            client_id: Some("t-cid".to_owned()),
            client_secret: Some("t-csec".to_owned()),
            tenant_id: None,
        });
    let chat_fail_res = test_rule(&teams_chat_posts, &pool, r_teams_chat_fail, u1).await;
    assert!(
        matches!(
            &chat_fail_res,
            Err(RuleTestError::Refused(msg)) if msg.contains("Cannot post message to chat")
        ),
        "expected chat refusal, got {chat_fail_res:?}"
    );

    // Project not connected to Slack (delete token) -> Refused("This project is not connected")
    sqlx::query(r#"DELETE FROM "WorkspaceProjectAuthToken" WHERE "projectId" = $1 AND "workspaceType" = 'Slack'"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    assert!(matches!(
        test_rule(&posts, &pool, r_post_fail, u1).await,
        Err(RuleTestError::Refused(msg)) if msg.contains("project is not connected")
    ));

    // Blocked project returns empty connections() + invalid UUID returns empty connections()
    assert!(rc.connections("not-a-uuid").await?.is_empty());
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = TRUE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    assert!(rc.connections(&project_id.to_string()).await?.is_empty());

    // Wave F3: rule_test Teams missing teamId, archive skipping Teams channels,
    // and closed-pool unavailable error helpers!
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = FALSE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken" SET "miscData" = '{}'::jsonb WHERE "projectId" = $1 AND "workspaceType" = 'MicrosoftTeams'"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let r_teams_no_team = Uuid::new_v4();
    insert_rule(
        r_teams_no_team,
        WorkspaceType::MicrosoftTeams.as_str(),
        json!({ "shouldCreateNewChannel": true, "newChannelTemplateName": "inc-" }),
    )
    .await?;
    assert!(matches!(
        test_rule(&posts, &pool, r_teams_no_team, u1).await,
        Err(RuleTestError::Refused(msg)) if msg.contains("teamId is required")
    ));

    // Archive on a record with a Teams channel skips Teams gracefully
    let teams_chan_f3 = WorkspaceRecordChannel::new(
        WorkspaceType::MicrosoftTeams,
        "19:teams-ch@thread.tacv2",
        "TeamsCh",
    );
    store_channels(&pool, &alert_rec, std::slice::from_ref(&teams_chan_f3)).await?;
    rc.archive(&alert_rec, "Resolved teams test").await;

    // Closed pool hits unavailable() & live.rs DB read error fallbacks cleanly
    pool.close().await;
    assert!(matches!(
        test_rule(&posts, &pool, r_teams_no_team, u1).await,
        Err(RuleTestError::Unavailable(_))
    ));
    // A project whose connections cannot be read is not one without any (#18848).
    assert!(rc.connections(&project_id.to_string()).await.is_err());

    srv.abort();
    Ok(())
}
