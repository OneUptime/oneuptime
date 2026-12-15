//! Unit and live-PostgreSQL integration tests for #14032 (`StatusPageSubscriberService`):
//! - Multi-channel validation (Email, SMS, Slack, Teams, SSRF-guarded Webhook)
//! - Allowed domains, private-user restrictions, language normalization, Free plan limits
//! - Duplicate contact checks (`holdsItsContact`) & stale replacement
//! - Confirmation links + 24h expiry + welcome emails + management links
//! - Lowercase `/^[0-9a-f]{64}$/` constant-time token matching
//! - Read-only `GET /unsubscribe` & atomic single-statement idempotent `POST /unsubscribe`
//! - Audit, workflow (`on-create`/`on-update`), realtime, and team unsubscribe notifications

mod common;

use axum::http::{Method, StatusCode};
use chrono::{Duration, Utc};
use common::{send, send_json, TestResult};
use ou_db_pg::{
    AuditEmitter, RealtimeEvent, RealtimeEventEmitter, RecordingAuditEmitter,
    RecordingWorkflowEmitter, WorkflowTriggerEmitter,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::*;
use ou_domain_platform::status_page_subscribers::{
    unsubscribe_token_matches, ALREADY_SUBSCRIBED_MESSAGE, CONFIRMATION_LINK_EXPIRED_MESSAGE,
    EMAIL_ONLY_PRIVATE_USERS_MESSAGE, NOT_PRIVATE_USER_MESSAGE, ONE_CONTACT_PER_SIGN_UP_MESSAGE,
    UNSUPPORTED_SUBSCRIBER_LANGUAGE_MESSAGE,
};
use parking_lot::Mutex;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Default)]
struct RecordingRealtimeEmitter {
    events: Mutex<Vec<RealtimeEvent>>,
}

impl RecordingRealtimeEmitter {
    fn events(&self) -> Vec<RealtimeEvent> {
        self.events.lock().clone()
    }
}

#[async_trait::async_trait]
impl RealtimeEventEmitter for RecordingRealtimeEmitter {
    async fn emit_realtime(&self, event: RealtimeEvent) {
        self.events.lock().push(event);
    }
}

#[test]
fn unsubscribe_token_matches_enforces_lowercase_64_hex_in_constant_time() {
    let tok = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let upper = tok.to_ascii_uppercase();
    assert!(unsubscribe_token_matches(Some(tok), tok));
    assert!(unsubscribe_token_matches(Some(tok), &upper));
    assert!(unsubscribe_token_matches(
        Some(tok),
        &format!("  {upper}  ")
    ));
    assert!(!unsubscribe_token_matches(Some(tok), "short"));
    assert!(!unsubscribe_token_matches(Some(tok), &"g".repeat(64)));
    assert!(!unsubscribe_token_matches(None, tok));
    assert!(!unsubscribe_token_matches(
        Some("not-hex-stored"),
        "not-hex-stored"
    ));
}

#[tokio::test]
async fn subscriber_validation_duplicates_confirmation_manage_and_hooks_in_memory() -> TestResult {
    let notifier = Arc::new(RecordingSubscriberNotifier::default());
    let audit = Arc::new(RecordingAuditEmitter::default());
    let workflow = Arc::new(RecordingWorkflowEmitter::default());
    let realtime = Arc::new(RecordingRealtimeEmitter::default());

    let (platform, store) = common::platform_parts();
    let state = Arc::new(
        platform
            .with_subscriber_notifier(Arc::clone(&notifier) as Arc<dyn SubscriberNotifier>)
            .with_audit_emitter(Arc::clone(&audit) as Arc<dyn AuditEmitter>)
            .with_workflow_emitter(Arc::clone(&workflow) as Arc<dyn WorkflowTriggerEmitter>)
            .with_realtime_emitter(Arc::clone(&realtime) as Arc<dyn RealtimeEventEmitter>),
    );
    let router = common::router(Arc::clone(&state));

    let project_id = Uuid::new_v4().to_string();
    let page_id = Uuid::new_v4().to_string();
    store.seed_status_page(StatusPageRecord {
        id: page_id.clone(),
        project_id: project_id.clone(),
        name: "Acme Cloud".to_string(),
        is_public: true,
        ..StatusPageRecord::default()
    });
    store.seed_subscriber_policy(StatusPageSubscriberPolicy {
        status_page_id: page_id.clone(),
        project_id: project_id.clone(),
        page_title: "Acme Cloud".to_string(),
        status_page_url: "https://status.acme.test".to_string(),
        enable_email_subscribers: true,
        enable_sms_subscribers: true,
        enable_slack_subscribers: true,
        enable_microsoft_teams_subscribers: true,
        enable_webhook_subscribers: true,
        allowed_subscriber_email_domains: vec!["acme.test".to_string()],
        ..StatusPageSubscriberPolicy::default()
    });

    // 1. Multiple contacts in one sign-up refused.
    let multi = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/subscribe/{page_id}"),
        &[],
        &json!({
            "subscriberEmail": "a@acme.test",
            "subscriberPhone": "+14155551234",
        }),
    )
    .await?;
    assert_eq!(multi.status, StatusCode::BAD_REQUEST);
    assert_eq!(multi.json()?["message"], ONE_CONTACT_PER_SIGN_UP_MESSAGE);

    // 2. Unsupported language refused.
    let bad_lang = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/subscribe/{page_id}"),
        &[],
        &json!({
            "subscriberEmail": "a@acme.test",
            "language": "xx-NOPE",
        }),
    )
    .await?;
    assert_eq!(bad_lang.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        bad_lang.json()?["message"],
        UNSUPPORTED_SUBSCRIBER_LANGUAGE_MESSAGE
    );

    // 3. Disallowed email domain refused.
    let bad_domain = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/subscribe/{page_id}"),
        &[],
        &json!({ "subscriberEmail": "a@outsider.example" }),
    )
    .await?;
    assert_eq!(bad_domain.status, StatusCode::BAD_REQUEST);

    // 4. SSRF private webhook refused on visitor sign-up; invalid Slack/Teams refused.
    for bad_body in [
        json!({ "subscriberWebhook": "http://127.0.0.1:8080/internal" }),
        json!({ "slackIncomingWebhookUrl": "https://evil.example/services/a/b/c" }),
        json!({ "microsoftTeamsIncomingWebhookUrl": "https://evil.example/webhook" }),
    ] {
        let resp = send_json(
            &router,
            Method::POST,
            &format!("/api/status-page/subscribe/{page_id}"),
            &[],
            &bad_body,
        )
        .await?;
        assert_eq!(resp.status, StatusCode::BAD_REQUEST, "body={bad_body}");
    }

    // 5. Valid email subscribe -> unconfirmed, sends Confirmation email, emits audit/workflow/realtime!
    let email_sub = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/subscribe/{page_id}"),
        &[],
        &json!({ "subscriberEmail": "alice@acme.test", "language": "de-AT" }),
    )
    .await?;
    assert_eq!(email_sub.status, StatusCode::OK);
    assert_eq!(email_sub.json()?["isSubscriptionConfirmed"], false);
    let alice_id = email_sub.json()?["subscriberId"]
        .as_str()
        .ok_or("alice id")?
        .to_string();

    let stored_alice = store
        .get_subscriber_full(&alice_id)
        .await?
        .ok_or("stored alice")?;
    assert_eq!(stored_alice.language.as_deref(), Some("de"));
    let confirm_code = stored_alice
        .subscription_confirmation_token
        .clone()
        .ok_or("confirm code")?;
    assert_eq!(notifier.messages().len(), 1);
    assert_eq!(
        notifier.messages()[0].kind,
        SubscriberNotificationKind::Confirmation
    );
    assert!(notifier.messages()[0].action_url.contains(&confirm_code));
    assert_eq!(audit.events().len(), 1);
    assert_eq!(workflow.events().len(), 1);
    assert_eq!(workflow.events()[0].trigger, "on-create");
    assert_eq!(realtime.events().len(), 1);
    assert_eq!(realtime.events()[0].event_type, "create");

    // 6. Duplicate active email refused!
    let dup = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/subscribe/{page_id}"),
        &[],
        &json!({ "subscriberEmail": "ALICE@acme.test" }),
    )
    .await?;
    assert_eq!(dup.status, StatusCode::BAD_REQUEST);
    assert_eq!(dup.json()?["message"], ALREADY_SUBSCRIBED_MESSAGE);

    // 7. Confirmation with bad token refused (404); valid uppercase token confirms + sends welcome ONCE!
    let bad_confirm = send(
        &router,
        Method::GET,
        &format!("/api/status-page/confirm-subscription/{alice_id}?verification-token=bad"),
        &[],
        None,
    )
    .await?;
    assert_eq!(bad_confirm.status, StatusCode::NOT_FOUND);

    let ok_confirm = send(
        &router,
        Method::GET,
        &format!(
            "/api/status-page/confirm-subscription/{alice_id}?verification-token={}",
            confirm_code.to_ascii_uppercase()
        ),
        &[],
        None,
    )
    .await?;
    assert_eq!(ok_confirm.status, StatusCode::OK);
    assert_eq!(notifier.messages().len(), 2);
    assert_eq!(
        notifier.messages()[1].kind,
        SubscriberNotificationKind::Subscribed
    );

    // 8. Slack subscriber starts immediately confirmed & sends welcome message!
    let slack_sub = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/subscribe/{page_id}"),
        &[],
        &json!({
            "slackIncomingWebhookUrl": "https://hooks.slack.com/services/T000/B000/XXXX",
            "slackWorkspaceName": "Acme Engineering",
        }),
    )
    .await?;
    assert_eq!(slack_sub.status, StatusCode::OK);
    assert_eq!(slack_sub.json()?["isSubscriptionConfirmed"], true);
    assert_eq!(notifier.messages().len(), 3);
    assert_eq!(notifier.messages()[2].channel, "slack");
    assert_eq!(
        notifier.messages()[2].kind,
        SubscriberNotificationKind::Subscribed
    );

    // 9. Manage subscription: sends link email for active Alice, nothing for unknown address, same 200!
    let manage_alice = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/manage-subscription/{page_id}"),
        &[],
        &json!({ "subscriberEmail": "alice@acme.test" }),
    )
    .await?;
    assert_eq!(manage_alice.status, StatusCode::OK);
    assert_eq!(notifier.messages().len(), 4);
    assert_eq!(
        notifier.messages()[3].kind,
        SubscriberNotificationKind::ManageSubscriptionLink
    );
    assert!(notifier.messages()[3]
        .action_url
        .contains(&stored_alice.record.unsubscribe_token));

    let manage_unknown = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/manage-subscription/{page_id}"),
        &[],
        &json!({ "subscriberEmail": "nobody@acme.test" }),
    )
    .await?;
    assert_eq!(manage_unknown.status, StatusCode::OK);
    assert_eq!(notifier.messages().len(), 4);

    // 10. Private-user restriction: non-email and non-private-user refused, private user allowed!
    let priv_page_id = Uuid::new_v4().to_string();
    store.seed_status_page(StatusPageRecord {
        id: priv_page_id.clone(),
        project_id: project_id.clone(),
        name: "Private Page".to_string(),
        is_public: true,
        ..StatusPageRecord::default()
    });
    store.seed_subscriber_policy(StatusPageSubscriberPolicy {
        status_page_id: priv_page_id.clone(),
        project_id: project_id.clone(),
        page_title: "Private Page".to_string(),
        status_page_url: format!("/status-page/{priv_page_id}"),
        limit_subscribers_to_private_users: true,
        ..StatusPageSubscriberPolicy::default()
    });
    store.seed_status_page_private_user(&priv_page_id, "vip@acme.test");

    let priv_sms = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/subscribe/{priv_page_id}"),
        &[],
        &json!({ "subscriberPhone": "+14155551234" }),
    )
    .await?;
    assert_eq!(priv_sms.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        priv_sms.json()?["message"],
        EMAIL_ONLY_PRIVATE_USERS_MESSAGE
    );

    let priv_outsider = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/subscribe/{priv_page_id}"),
        &[],
        &json!({ "subscriberEmail": "outsider@acme.test" }),
    )
    .await?;
    assert_eq!(priv_outsider.status, StatusCode::BAD_REQUEST);
    assert_eq!(priv_outsider.json()?["message"], NOT_PRIVATE_USER_MESSAGE);

    let priv_vip = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/subscribe/{priv_page_id}"),
        &[],
        &json!({ "subscriberEmail": "vip@acme.test" }),
    )
    .await?;
    assert_eq!(priv_vip.status, StatusCode::OK);

    // 11. Expired unconfirmed confirmation link (>24h) refused with 400!
    let expired_id = Uuid::new_v4().to_string();
    let expired_code = "b".repeat(64);
    store.seed_subscriber_full(StatusPageSubscriberFull {
        record: StatusPageSubscriberRecord {
            id: expired_id.clone(),
            status_page_id: page_id.clone(),
            project_id: project_id.clone(),
            subscriber_email: Some("expired@acme.test".to_string()),
            unsubscribe_token: "c".repeat(64),
            is_confirmed: false,
            is_unsubscribed: false,
            subscribed_resource_ids: Vec::new(),
        },
        subscription_confirmation_token: Some(expired_code.clone()),
        created_at: Some(Utc::now() - Duration::hours(25)),
        ..StatusPageSubscriberFull::from_record(StatusPageSubscriberRecord {
            id: expired_id.clone(),
            status_page_id: page_id.clone(),
            project_id: project_id.clone(),
            subscriber_email: Some("expired@acme.test".to_string()),
            unsubscribe_token: "c".repeat(64),
            is_confirmed: false,
            is_unsubscribed: false,
            subscribed_resource_ids: Vec::new(),
        })
    });
    let exp_resp = send(
        &router,
        Method::GET,
        &format!(
            "/api/status-page/confirm-subscription/{expired_id}?verification-token={expired_code}"
        ),
        &[],
        None,
    )
    .await?;
    assert_eq!(exp_resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        exp_resp.json()?["message"],
        CONFIRMATION_LINK_EXPIRED_MESSAGE
    );

    // And because that unconfirmed link expired, re-subscribing the same email succeeds & replaces it!
    let resub = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/subscribe/{page_id}"),
        &[],
        &json!({ "subscriberEmail": "expired@acme.test" }),
    )
    .await?;
    assert_eq!(resub.status, StatusCode::OK);

    Ok(())
}

#[tokio::test]
async fn atomic_unsubscribe_read_only_get_and_team_notice_on_live_postgres() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let notifier = Arc::new(RecordingSubscriberNotifier::default());
    let audit = Arc::new(RecordingAuditEmitter::default());
    let workflow = Arc::new(RecordingWorkflowEmitter::default());
    let realtime = Arc::new(RecordingRealtimeEmitter::default());

    let config = PlatformConfig::default();
    let pg_store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = Arc::new(
        PlatformDomainState::with_components(
            config,
            Arc::clone(&pg_store) as Arc<dyn PlatformStore>,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
            Arc::new(InMemoryHealthProbe::default()),
            Arc::new(InMemoryImporterClient::default()),
        )
        .with_subscriber_notifier(Arc::clone(&notifier) as Arc<dyn SubscriberNotifier>)
        .with_audit_emitter(Arc::clone(&audit) as Arc<dyn AuditEmitter>)
        .with_workflow_emitter(Arc::clone(&workflow) as Arc<dyn WorkflowTriggerEmitter>)
        .with_realtime_emitter(Arc::clone(&realtime) as Arc<dyn RealtimeEventEmitter>),
    );
    let router = common::router(Arc::clone(&state));

    // Seed Project, Owner User, Team, TeamMember, StatusPage, StatusPageOwnerUser.
    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let page_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Acme', $2, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("acme-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isEmailVerified", "createdAt", "updatedAt")
           VALUES ($1, 1, 'owner@acme.test', $2, true, NOW(), NOW())"#,
    )
    .bind(owner_id)
    .bind(format!("owner-{}", owner_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'SRE', $3, NOW(), NOW())"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("sre-{}", team_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, true, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(owner_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "StatusPage" (
             "_id", "version", "projectId", "name", "slug", "pageTitle",
             "isPublicStatusPage", "enableEmailSubscribers", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Acme Status', $3, 'Acme Status', true, true, NOW(), NOW())"#,
    )
    .bind(page_id)
    .bind(project_id)
    .bind(format!("status-{}", page_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "StatusPageOwnerUser" ("_id", "version", "projectId", "statusPageId", "userId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(page_id)
    .bind(owner_id)
    .execute(&pool)
    .await?;

    // Seed a team-added subscriber in PostgreSQL via upsert_subscriber_full.
    let sub_id = Uuid::new_v4().to_string();
    let token = "d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3";
    pg_store
        .upsert_subscriber_full(StatusPageSubscriberFull {
            record: StatusPageSubscriberRecord {
                id: sub_id.clone(),
                status_page_id: page_id.to_string(),
                project_id: project_id.to_string(),
                subscriber_email: Some("customer@client.test".to_string()),
                unsubscribe_token: token.to_string(),
                is_confirmed: true,
                is_unsubscribed: false,
                subscribed_resource_ids: Vec::new(),
            },
            is_added_by_team: true,
            created_by_user_id: Some(owner_id.to_string()),
            ..StatusPageSubscriberFull::from_record(StatusPageSubscriberRecord {
                id: sub_id.clone(),
                status_page_id: page_id.to_string(),
                project_id: project_id.to_string(),
                subscriber_email: Some("customer@client.test".to_string()),
                unsubscribe_token: token.to_string(),
                is_confirmed: true,
                is_unsubscribed: false,
                subscribed_resource_ids: Vec::new(),
            })
        })
        .await?;

    // 1. GET /unsubscribe with UPPERCASE token is READ-ONLY and returns Subscribed + details!
    let get_resp = send(
        &router,
        Method::GET,
        &format!(
            "/api/status-page/unsubscribe/{page_id}/{sub_id}/{}",
            token.to_ascii_uppercase()
        ),
        &[],
        None,
    )
    .await?;
    assert_eq!(get_resp.status, StatusCode::OK);
    assert!(get_resp
        .header("cache-control")
        .unwrap_or("")
        .contains("no-store"));
    let get_json = get_resp.json()?;
    assert_eq!(get_json["state"], "Subscribed");
    assert_eq!(get_json["channel"], "email");
    assert_eq!(get_json["contact"], "customer@client.test");
    assert_eq!(get_json["wasAddedByTeam"], true);

    // Confirm GET did NOT mutate PostgreSQL!
    let still_active = pg_store
        .get_subscriber_full(&sub_id)
        .await?
        .ok_or("sub missing")?;
    assert!(!still_active.record.is_unsubscribed);
    assert!(audit.events().is_empty());

    // 2. Concurrent POST /unsubscribe -> atomic single-statement idempotency:
    //    BOTH answer 200 Unsubscribed, but hooks & team notice fire EXACTLY ONCE!
    let uri = format!(
        "/api/status-page/unsubscribe/{page_id}/{sub_id}/{}",
        token.to_ascii_uppercase()
    );
    let (r1, r2) = tokio::join!(
        send(&router, Method::POST, &uri, &[], None),
        send(&router, Method::POST, &uri, &[], None),
    );
    let r1 = r1?;
    let r2 = r2?;
    assert_eq!(r1.status, StatusCode::OK);
    assert_eq!(r2.status, StatusCode::OK);
    assert_eq!(r1.json()?["state"], "Unsubscribed");
    assert_eq!(r2.json()?["state"], "Unsubscribed");

    // Verify DB state + single firing of audit, workflow, realtime, and team notice!
    let after = pg_store
        .get_subscriber_full(&sub_id)
        .await?
        .ok_or("sub missing after")?;
    assert!(after.record.is_unsubscribed);
    assert!(after.unsubscribed_at.is_some());

    assert_eq!(audit.events().len(), 1);
    assert_eq!(audit.events()[0].operation, "Update");
    assert_eq!(workflow.events().len(), 1);
    assert_eq!(workflow.events()[0].trigger, "on-update");
    assert_eq!(realtime.events().len(), 1);
    assert_eq!(realtime.events()[0].event_type, "update");

    let notices = notifier.team_notices();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].contact, "customer@client.test");
    assert_eq!(
        notices[0].recipient_emails,
        vec!["owner@acme.test".to_string()]
    );

    // 3. Subsequent GET now reports state == "Unsubscribed".
    let get_after = send(&router, Method::GET, &uri, &[], None).await?;
    assert_eq!(get_after.status, StatusCode::OK);
    assert_eq!(get_after.json()?["state"], "Unsubscribed");

    pool.close().await;
    drop(db);
    Ok(())
}
