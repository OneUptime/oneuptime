//! Unit and live-PostgreSQL integration tests for #14032 (`StatusPageSubscriberService`):
//! - Multi-channel validation (Email, SMS, Slack, Teams, SSRF-guarded Webhook)
//! - Allowed domains, private-user restrictions, language normalization, Free plan limits
//! - Duplicate contact checks (`holdsItsContact`) & stale replacement
//! - Confirmation links + 24h expiry + welcome emails + management links
//! - Lowercase `/^[0-9a-f]{64}$/` constant-time token matching
//! - Read-only `GET /unsubscribe` & atomic single-statement idempotent `POST /unsubscribe`
//! - Audit, workflow (`on-create`/`on-update`), realtime, and team unsubscribe notifications
use crate::common;
use crate::common::{send, send_json, TestResult};
use axum::http::{Method, StatusCode};
use chrono::{Duration, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::testing::store_record;
use ou_db_pg::{
    AuditEmitter, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, RealtimeEvent,
    RealtimeEventEmitter, RecordingAuditEmitter, RecordingWorkflowEmitter, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission, WorkflowTriggerEmitter,
};
use ou_domain_core::message_limits::{MessageKind, MessageLimitConfig, MessageLimits};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::*;
use ou_domain_platform::status_page_subscribers::{
    unsubscribe_token_matches, NewSubscriberMessages, SubscriberMessageLimits,
    ALREADY_SUBSCRIBED_MESSAGE, CONFIRMATION_LINK_EXPIRED_MESSAGE,
    EMAIL_ONLY_PRIVATE_USERS_MESSAGE, FREE_PLAN_SUBSCRIBER_LIMIT_MESSAGE, NOT_OWN_EMAIL_MESSAGE,
    NOT_SIGNED_IN_READER_MESSAGE, ONE_CONTACT_PER_SIGN_UP_MESSAGE,
    UNSUPPORTED_SUBSCRIBER_LANGUAGE_MESSAGE,
};
use ou_model_hooks::{
    register_model_hooks, ModelHookDeps, StatusPageSubscriberMessagesRelay, TEAMS_WEBHOOK_DOMAINS,
};
use ou_security::{
    ClientIpResolver, DistinctRefusal, InMemoryRateLimitStore, ManualClock, RateLimitStore,
    RateLimitStoreError,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tokio::task::JoinSet;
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

/// The Subscribe page shows `https://outlook.office.com/webhook/...` as an example (#18575).
#[tokio::test]
async fn a_visitor_subscribes_with_a_teams_webhook_at_any_domain_the_guide_names() -> TestResult {
    let (platform, store) = common::platform_parts();
    let router = common::router(Arc::new(platform));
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
        project_id,
        enable_microsoft_teams_subscribers: true,
        ..StatusPageSubscriberPolicy::default()
    });
    let path = format!("/api/status-page/subscribe/{page_id}");
    for domain in TEAMS_WEBHOOK_DOMAINS {
        for (host, is_taken) in [
            (domain.to_string(), true),
            (format!("outlook.{domain}"), true),
            (format!("not{domain}"), false),
            (format!("{domain}.example.com"), false),
        ] {
            let body = json!({
                "microsoftTeamsIncomingWebhookUrl": format!("https://{host}/webhook/1"),
                "microsoftTeamsWorkspaceName": "Acme",
            });
            let answer = send_json(&router, Method::POST, &path, &[], &body).await?;
            if is_taken {
                assert_eq!(answer.status, StatusCode::OK, "{host}: {}", answer.text()?);
            } else {
                assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{host}");
                assert_eq!(
                    answer.json()?["message"],
                    "Invalid Microsoft Teams Incoming Webhook URL.",
                    "{host}"
                );
            }
        }
    }
    Ok(())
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
        domains: vec![common::verified_domain("status.acme.test", None)],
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
    // For everything on the page: its entry names no resources.
    let told = audit.creates();
    let [(event, lists)] = told.as_slice() else {
        return Err(format!("one entry of the sign-up: {told:?}").into());
    };
    assert_eq!(event.table_name, "StatusPageSubscriber");
    assert_eq!(event.record_id, alice_id);
    assert_eq!(event.tenant_id.as_ref(), Some(&project_id));
    assert_eq!(event.actor_type, "System");
    assert!(lists.is_empty(), "{lists:?}");
    assert_eq!(workflow.events().len(), 1);
    assert_eq!(workflow.events()[0].trigger, "on-create");
    assert_eq!(realtime.events().len(), 1);
    assert_eq!(realtime.events()[0].event_type, "create");

    // 6. The address again while it waits for its confirmation: a link was sent, and when to
    // come back for another.
    let dup = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/subscribe/{page_id}"),
        &[],
        &json!({ "subscriberEmail": "ALICE@acme.test" }),
    )
    .await?;
    assert_eq!(dup.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(dup.header("retry-after").is_some());
    assert_eq!(
        dup.json()?["message"],
        "We already sent a link to confirm this subscription to this email address. Open it to subscribe, and check your spam folder if you cannot find it. The link works for 24 hours; after that, you can sign up again for a new one."
    );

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

    // 10. A page that takes only its private users subscribes the reader who is signed in to
    //     it, with the address they sign in with, and tells nobody else who its readers are.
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
        limit_subscribers_to_private_users: true,
        ..StatusPageSubscriberPolicy::default()
    });
    let (session_id, reader_id) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    store.seed_status_page_private_session(&priv_page_id, &session_id, &reader_id, "vip@acme.test");
    let now = state.config.now().timestamp();
    let session = ou_crypto::sign_hs256_jwt(
        &json!({
            "userId": reader_id,
            "statusPageId": priv_page_id,
            "sessionId": session_id,
            "purpose": "status-page-session",
            "iat": now,
            "exp": now + 900,
        }),
        &state.config.token_signing_key,
    )?;
    let session_cookie = format!("user-token-{priv_page_id}={session}");
    let as_reader = [("cookie", session_cookie.as_str())];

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

    for (headers, address, refused) in [
        (
            &[][..],
            "outsider@acme.test",
            Some(NOT_SIGNED_IN_READER_MESSAGE),
        ),
        // The same words for an address that is a private user's.
        (&[][..], "vip@acme.test", Some(NOT_SIGNED_IN_READER_MESSAGE)),
        (
            &as_reader[..],
            "somebody-else@acme.test",
            Some(NOT_OWN_EMAIL_MESSAGE),
        ),
        (&as_reader[..], "VIP@acme.test", None),
    ] {
        let answer = send_json(
            &router,
            Method::POST,
            &format!("/api/status-page/subscribe/{priv_page_id}"),
            headers,
            &json!({ "subscriberEmail": address }),
        )
        .await?;
        match refused {
            Some(message) => {
                assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{address}");
                assert_eq!(answer.json()?["message"], message, "{address}");
            }
            None => assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?),
        }
    }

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

/// A public status page with its project and its owner, a member of the project's team: the
/// project, the owner and the page.
async fn seed_owned_page(pool: &PgPool) -> TestResult<(Uuid, Uuid, Uuid)> {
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
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isEmailVerified", "createdAt", "updatedAt")
           VALUES ($1, 1, 'owner@acme.test', $2, true, NOW(), NOW())"#,
    )
    .bind(owner_id)
    .bind(format!("owner-{}", owner_id.simple()))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'SRE', $3, NOW(), NOW())"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("sre-{}", team_id.simple()))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, true, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(owner_id)
    .execute(pool)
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
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "StatusPageOwnerUser" ("_id", "version", "projectId", "statusPageId", "userId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(page_id)
    .bind(owner_id)
    .execute(pool)
    .await?;
    Ok((project_id, owner_id, page_id))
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
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            audit_emitter: Some(Arc::clone(&audit) as Arc<dyn AuditEmitter>),
            ..PgServiceConfig::default()
        },
    );
    let state = Arc::new(
        PlatformDomainState::with_components(
            config,
            Arc::clone(&pg_store) as Arc<dyn PlatformStore>,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
        )
        .with_subscriber_notifier(Arc::clone(&notifier) as Arc<dyn SubscriberNotifier>)
        .with_audit_emitter(Arc::clone(&audit) as Arc<dyn AuditEmitter>)
        .with_hooked_service(Arc::new(service))
        .with_workflow_emitter(Arc::clone(&workflow) as Arc<dyn WorkflowTriggerEmitter>)
        .with_realtime_emitter(Arc::clone(&realtime) as Arc<dyn RealtimeEventEmitter>),
    );
    let router = common::router(Arc::clone(&state));

    let (project_id, owner_id, page_id) = seed_owned_page(&pool).await?;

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
    assert_eq!(get_json["channel"], "Email");
    assert_eq!(get_json["contact"], "customer@client.test");
    assert_eq!(get_json["wasAddedByTeam"], true);

    // Confirm GET did NOT mutate PostgreSQL!
    let still_active = pg_store
        .get_subscriber_full(&sub_id)
        .await?
        .ok_or("sub missing")?;
    assert!(!still_active.record.is_unsubscribed);
    assert!(audit.updates().is_empty());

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

    let told = audit.updates();
    let [told] = told.as_slice() else {
        return Err(format!("one entry of the subscription's end: {told:?}").into());
    };
    assert_eq!(told.event.table_name, "StatusPageSubscriber");
    assert_eq!(told.event.record_id, sub_id);
    assert_eq!(told.event.tenant_id, Some(project_id.to_string()));
    assert_eq!(told.event.actor_type, "System");
    assert_eq!(json!(told.before), json!({ "isUnsubscribed": false }));
    assert_eq!(json!(told.after), json!({ "isUnsubscribed": true }));
    assert_eq!(workflow.events().len(), 1);
    assert_eq!(workflow.events()[0].trigger, "on-update");
    assert_eq!(realtime.events().len(), 1);
    assert_eq!(realtime.events()[0].event_type, "update");

    let notices = notifier.team_notices();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].channel, "Email");
    assert_eq!(notices[0].contact, "customer@client.test");
    assert_eq!(
        notices[0].recipients,
        vec![NoticeRecipient {
            user_id: owner_id.to_string(),
            email: "owner@acme.test".to_string(),
        }]
    );
    assert_eq!(notices[0].status_page_name, "Acme Status");
    // The owner who added it has no name: they are named by their email address.
    assert_eq!(notices[0].added_by_name.as_deref(), Some("owner@acme.test"));
    assert!(
        notices[0].subscriber_list_url.ends_with(&format!(
            "/dashboard/{project_id}/status-pages/{page_id}/subscribers"
        )),
        "{}",
        notices[0].subscriber_list_url
    );

    // 3. Subsequent GET now reports state == "Unsubscribed".
    let get_after = send(&router, Method::GET, &uri, &[], None).await?;
    assert_eq!(get_after.status, StatusCode::OK);
    assert_eq!(get_after.json()?["state"], "Unsubscribed");

    // 4. Subscribed again and unsubscribed again within 24 hours: the team is not told twice
    //    (`isFirstUnsubscribeNoticeInWindow`).
    sqlx::query(
        r#"UPDATE "StatusPageSubscriber" SET "isUnsubscribed" = false, "unsubscribedAt" = NULL
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&sub_id)?)
    .execute(&pool)
    .await?;
    let again = send(&router, Method::POST, &uri, &[], None).await?;
    assert_eq!(again.status, StatusCode::OK);
    assert_eq!(again.json()?["state"], "Unsubscribed");
    assert_eq!(audit.updates().len(), 2);
    assert_eq!(notifier.team_notices().len(), 1);

    // 5. Subscribed again to one thing the page shows, in another language: one entry, of what
    //    changed and nothing else.
    sqlx::query(r#"UPDATE "StatusPage" SET "allowSubscribersToChooseResources" = true"#)
        .execute(&pool)
        .await?;
    let api = Uuid::new_v4().to_string();
    let shown = json!({
        "_id": api, "projectId": project_id, "statusPageId": page_id, "displayName": "API",
        "order": 1, "version": 1,
    });
    let shown = shown.as_object().ok_or("not a row")?;
    store_record(&pool, "StatusPageResource", shown).await?;
    let chosen = send_json(
        &router,
        Method::PUT,
        &format!("/api/status-page/update-subscription/{page_id}/{sub_id}/{token}"),
        &[],
        &json!({ "data": {
            "isUnsubscribed": false,
            "isSubscribedToAllResources": false,
            "statusPageResources": [{ "_id": api }],
            "language": "da",
        } }),
    )
    .await?;
    assert_eq!(chosen.status, StatusCode::OK, "{}", chosen.text()?);
    let told = audit.updates();
    let told = told.get(2).ok_or("no entry of the choice")?;
    let (was, now) = (&told.before, &told.after);
    let changed = [
        "isSubscribedToAllResources",
        "isUnsubscribed",
        "language",
        "statusPageResources",
    ];
    assert_eq!(now.keys().collect::<Vec<_>>(), changed);
    assert_eq!(was["isUnsubscribed"], true);
    assert_eq!(now["isUnsubscribed"], false);
    assert_eq!(was["statusPageResources"], json!([]));
    assert_eq!(now["statusPageResources"][0]["_id"], api);
    assert_eq!(now["language"], "da");

    // 6. Whoever signs up for one thing the page shows: the entry of it names that, once.
    assert!(audit.creates().is_empty());
    let signed_up = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/subscribe/{page_id}"),
        &[],
        &json!({
            "subscriberEmail": "reader@client.test",
            "isSubscribedToAllResources": false,
            "statusPageResources": [{ "_id": api }, { "_id": api.to_uppercase() }],
        }),
    )
    .await?;
    assert_eq!(signed_up.status, StatusCode::OK, "{}", signed_up.text()?);
    let reader = signed_up.json()?["subscriberId"].clone();
    let told = audit.creates();
    let [(event, lists)] = told.as_slice() else {
        return Err(format!("one entry of the sign-up: {told:?}").into());
    };
    assert_eq!(json!(event.record_id), reader);
    assert_eq!(event.tenant_id, Some(project_id.to_string()));
    assert_eq!(event.actor_type, "System");
    assert_eq!(
        json!(lists),
        json!({ "statusPageResources": [{ "_id": api }] })
    );

    // 7. Whoever stops the reports alone: the entry of it names nothing else.
    let before = audit.updates().len();
    let stopped = send_json(
        &router,
        Method::PUT,
        &format!("/api/status-page/update-subscription/{page_id}/{sub_id}/{token}"),
        &[],
        &json!({ "isSubscribedToReports": false }),
    )
    .await?;
    assert_eq!(stopped.status, StatusCode::OK, "{}", stopped.text()?);
    let told = audit.updates().split_off(before);
    let [told] = told.as_slice() else {
        return Err(format!("one entry of the stopped reports: {told:?}").into());
    };
    assert_eq!(told.event.record_id, sub_id);
    assert_eq!(json!(told.before), json!({ "isSubscribedToReports": true }));
    assert_eq!(json!(told.after), json!({ "isSubscribedToReports": false }));

    pool.close().await;
    drop(db);
    Ok(())
}

/// The Update Subscription page sends every choice it shows with each save. Workflows and open
/// pages hear of the ones that changed, and of none when the subscription is saved as it was.
#[tokio::test]
async fn a_saved_subscription_tells_only_of_the_choices_that_changed() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, _, page_id) = seed_owned_page(&pool).await?;
    sqlx::query(
        r#"UPDATE "StatusPage" SET "allowSubscribersToChooseResources" = true,
                  "allowSubscribersToChooseEventTypes" = true"#,
    )
    .execute(&pool)
    .await?;
    let shown = [Uuid::new_v4().to_string(), Uuid::new_v4().to_string()];
    for (order, id) in shown.iter().enumerate() {
        let resource = json!({
            "_id": id, "projectId": project_id, "statusPageId": page_id, "displayName": "API",
            "order": order + 1, "version": 1,
        });
        let resource = resource.as_object().ok_or("not a row")?;
        store_record(&pool, "StatusPageResource", resource).await?;
    }

    let workflow = Arc::new(RecordingWorkflowEmitter::default());
    let realtime = Arc::new(RecordingRealtimeEmitter::default());
    let config = PlatformConfig::default();
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = PlatformDomainState::with_components(
        config,
        Arc::clone(&store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
    )
    .with_workflow_emitter(Arc::clone(&workflow) as Arc<dyn WorkflowTriggerEmitter>)
    .with_realtime_emitter(Arc::clone(&realtime) as Arc<dyn RealtimeEventEmitter>);
    let router = common::router(Arc::new(state));

    let (id, token) = (Uuid::new_v4().to_string(), "a".repeat(64));
    store
        .upsert_subscriber_full(StatusPageSubscriberFull {
            language: Some("da".to_string()),
            is_subscribed_to_all_event_types: false,
            status_page_event_types: vec!["Incident".to_string(), "Announcement".to_string()],
            ..StatusPageSubscriberFull::from_record(StatusPageSubscriberRecord {
                id: id.clone(),
                status_page_id: page_id.to_string(),
                project_id: project_id.to_string(),
                subscriber_email: Some("reader@client.test".to_string()),
                unsubscribe_token: token.clone(),
                is_confirmed: true,
                is_unsubscribed: false,
                subscribed_resource_ids: shown.to_vec(),
            })
        })
        .await?;
    let path = format!("/api/status-page/update-subscription/{page_id}/{id}/{token}");
    let save = async |choices: &Value| -> TestResult {
        let saved = send_json(&router, Method::PUT, &path, &[], choices).await?;
        assert_eq!(saved.status, StatusCode::OK, "{}", saved.text()?);
        Ok(())
    };

    // A list in another order says the same.
    let mut choices = json!({ "data": {
        "isUnsubscribed": false,
        "isSubscribedToAllResources": false,
        "statusPageResources": [{ "_id": shown[1] }, { "_id": shown[0] }],
        "isSubscribedToAllEventTypes": false,
        "statusPageEventTypes": ["Announcement", "Incident"],
        "isSubscribedToReports": true,
        "language": "da",
    } });
    for _ in 0..2 {
        save(&choices).await?;
    }
    assert!(workflow.events().is_empty(), "{:?}", workflow.events());
    assert!(realtime.events().is_empty(), "{:?}", realtime.events());

    choices["data"]["isSubscribedToReports"] = json!(false);
    choices["data"]["statusPageResources"] = json!([{ "_id": shown[0] }]);
    save(&choices).await?;
    let told = workflow.events();
    let [told] = told.as_slice() else {
        return Err(format!("one change of the subscription: {told:?}").into());
    };
    assert_eq!(told.trigger, "on-update");
    assert_eq!(
        json!(told.data),
        json!({
            "_id": id,
            "isSubscribedToReports": false,
            "statusPageResources": [{ "_id": shown[0] }],
        })
    );
    assert_eq!(realtime.events().len(), 1);
    let saved = store
        .get_subscriber_full(&id)
        .await?
        .ok_or("no subscriber")?;
    assert!(!saved.is_subscribed_to_reports);
    assert_eq!(saved.record.subscribed_resource_ids, shown[..1]);
    Ok(())
}

/// A subscriber that an API key adds is the team's, though nobody signed in added it: its
/// unsubscribe page says so, and the page's owner hears once when it leaves. Whoever signs up
/// on the status page is not (#16948).
#[tokio::test]
async fn the_team_hears_when_a_subscriber_an_api_key_added_unsubscribes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, owner_id, page_id) = seed_owned_page(&pool).await?;
    let notifier = Arc::new(RecordingSubscriberNotifier::default());
    let config = PlatformConfig::default();
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::new().with_postgres(pool.clone()),
    )?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: config.encryption_secret.clone(),
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = PlatformDomainState::with_components(
        config,
        Arc::clone(&store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
    )
    .with_subscriber_notifier(Arc::clone(&notifier) as Arc<dyn SubscriberNotifier>);
    let router = common::router(Arc::new(state));

    let project = project_id.to_string();
    let mut api_key =
        InteractionProps::for_api_key(project.as_str(), Uuid::new_v4().to_string(), Some("Lists"));
    api_key.user_tenant_access_permission.insert(
        project.clone(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("StatusPageAdmin")],
            is_sso_sign_in_awaited: false,
        },
    );
    let list = json!({"statusPageId": page_id, "subscriberEmail": "everybody@client.test"});
    let added = service
        .create(
            find_table("StatusPageSubscriber").ok_or("no subscribers")?,
            list.as_object().cloned().unwrap_or_default(),
            &api_key,
            Vec::new(),
        )
        .await?;
    let added = added.record["_id"].as_str().ok_or("no id")?.to_string();
    let signed_up = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/subscribe/{page_id}"),
        &[],
        &json!({ "subscriberEmail": "visitor@client.test" }),
    )
    .await?;
    assert_eq!(signed_up.status, StatusCode::OK, "{}", signed_up.text()?);
    let signed_up = signed_up.json()?["subscriberId"]
        .as_str()
        .ok_or("no visitor")?
        .to_string();

    for (subscriber, is_the_teams) in [(&added, true), (&signed_up, false)] {
        let stored = store
            .get_subscriber_full(subscriber)
            .await?
            .ok_or("no subscriber")?;
        assert_eq!(stored.is_added_by_team, is_the_teams);
        let link = format!(
            "/api/status-page/unsubscribe/{page_id}/{subscriber}/{}",
            stored.record.unsubscribe_token
        );
        let page = send(&router, Method::GET, &link, &[], None).await?;
        assert_eq!(page.json()?["wasAddedByTeam"], is_the_teams);
        let left = send(&router, Method::POST, &link, &[], None).await?;
        assert_eq!(left.json()?["state"], "Unsubscribed");
    }
    let notices = notifier.team_notices();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].contact, "everybody@client.test");
    assert_eq!(notices[0].added_by_name, None);
    let owner = NoticeRecipient {
        user_id: owner_id.to_string(),
        email: "owner@acme.test".to_string(),
    };
    assert_eq!(notices[0].recipients, [owner]);
    Ok(())
}

/// The links of a new subscriber's emails confirm it and take it off the list: what they prove
/// it with is made by its create, whose answer does not hold it (#17081).
#[tokio::test]
async fn the_links_in_a_new_subscribers_emails_work() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, _, page_id) = seed_owned_page(&pool).await?;
    let notifier = Arc::new(RecordingSubscriberNotifier::default());
    let config = PlatformConfig::default();
    let relay = StatusPageSubscriberMessagesRelay::new();
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::new().with_status_page_subscriber_messages(relay.clone()),
    )?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: config.encryption_secret.clone(),
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = PlatformDomainState::with_components(
        config,
        store as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
    )
    .with_subscriber_notifier(Arc::clone(&notifier) as Arc<dyn SubscriberNotifier>);
    let state = Arc::new(state);
    assert!(relay.fill(Arc::new(NewSubscriberMessages::new(Arc::clone(&state)))));
    let router = common::router(state);

    let table = find_table("StatusPageSubscriber").ok_or("no subscribers")?;
    let subscriber = json!({
        "projectId": project_id,
        "statusPageId": page_id,
        "subscriberEmail": "reader@client.test",
    });
    let subscriber = subscriber.as_object().cloned().unwrap_or_default();
    let root = InteractionProps::root();
    service.create(table, subscriber, &root, Vec::new()).await?;
    // The message is sent beside the create, which does not wait for it.
    let sent = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            if let Some(message) = notifier.messages().into_iter().next() {
                return message;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await?;
    assert_eq!(sent.kind, SubscriberNotificationKind::Confirmation);

    let (_, confirm) = sent
        .action_url
        .split_once("/confirm-subscription/")
        .ok_or("no link that confirms")?;
    let confirm = format!("/api/status-page/confirm-subscription/{confirm}");
    let confirmed = send(&router, Method::GET, &confirm, &[], None).await?;
    assert_eq!(confirmed.json()?["confirmed"], true);

    let (_, leave) = sent
        .unsubscribe_url
        .split_once("/unsubscribe/")
        .ok_or("no link to leave by")?;
    // The page posts the subscriber and the code the link holds, "<id>-<code>".
    let (subscriber, code) = leave.rsplit_once('-').ok_or("no code")?;
    let leave = format!("/api/status-page/unsubscribe/{page_id}/{subscriber}/{code}");
    let left = send(&router, Method::POST, &leave, &[], None).await?;
    assert_eq!(left.json()?["state"], "Unsubscribed");
    Ok(())
}

/// Visitors who sign up at the same moment do not pass the hundred subscribers of the Free plan
/// (#17243).
#[tokio::test]
async fn visitors_who_sign_up_together_do_not_pass_the_free_plans_limit() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, _, page_id) = seed_owned_page(&pool).await?;
    sqlx::query(r#"UPDATE "Project" SET "planName" = 'Free' WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageSubscriber" ("projectId", "statusPageId", "subscriberEmail", "version")
           SELECT $1, $2, 'reader' || number || '@client.test', 1 FROM generate_series(1, 95) AS number"#,
    )
    .bind(project_id)
    .bind(page_id)
    .execute(&pool)
    .await?;
    let config = PlatformConfig {
        is_billing_enabled: true,
        ..PlatformConfig::default()
    };
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = PlatformDomainState::with_components(
        config,
        store as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
    );
    let router = common::router(Arc::new(state));

    let mut sent = JoinSet::new();
    for visitor in 0..20 {
        let (router, page) = (
            router.clone(),
            format!("/api/status-page/subscribe/{page_id}"),
        );
        let visitor = json!({ "subscriberEmail": format!("visitor{visitor}@client.test") });
        sent.spawn(async move { send_json(&router, Method::POST, &page, &[], &visitor).await });
    }
    let mut taken = 0;
    while let Some(answer) = sent.join_next().await {
        let answer = answer??;
        if answer.status == StatusCode::OK {
            taken += 1;
        } else {
            assert_eq!(answer.status, StatusCode::BAD_REQUEST);
            assert_eq!(
                answer.json()?["message"],
                FREE_PLAN_SUBSCRIBER_LIMIT_MESSAGE
            );
        }
    }
    assert_eq!(taken, 5);
    Ok(())
}

#[tokio::test]
async fn subscriber_envelopes_languages_urls_and_empty_update_refusal() -> TestResult {
    let notifier = Arc::new(RecordingSubscriberNotifier::default());
    let (platform, store) = common::platform_parts();
    let state = Arc::new(
        platform.with_subscriber_notifier(Arc::clone(&notifier) as Arc<dyn SubscriberNotifier>),
    );
    let router = common::router(Arc::clone(&state));

    let project_id = Uuid::new_v4().to_string();
    let page_id = Uuid::new_v4().to_string();
    let res_id = Uuid::new_v4().to_string();
    store.seed_status_page(StatusPageRecord {
        id: page_id.clone(),
        project_id: project_id.clone(),
        name: "Nordic Cloud".to_string(),
        is_public: true,
        ..StatusPageRecord::default()
    });
    store.seed_status_page_content(
        &page_id,
        StatusPageContent {
            resources: vec![json!({ "_id": res_id, "displayName": "API" })],
            ..StatusPageContent::default()
        },
    );
    store.seed_subscriber_policy(StatusPageSubscriberPolicy {
        status_page_id: page_id.clone(),
        project_id: project_id.clone(),
        page_title: "Nordic Cloud".to_string(),
        enable_email_subscribers: true,
        show_subscriber_page_on_status_page: true,
        ..StatusPageSubscriberPolicy::default()
    });
    store.seed_status_page_master_page(StatusPageMasterPageRecord {
        id: page_id.clone(),
        project_id: project_id.clone(),
        name: "Nordic Cloud".to_string(),
        is_public_status_page: true,
        allow_subscribers_to_choose_resources: true,
        allow_subscribers_to_choose_event_types: true,
        ..StatusPageMasterPageRecord::default()
    });

    // 1. `{ "data": { ... } }` envelope + OneUptime typed Email + Node 18-language code ("da").
    let sub_resp = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/subscribe/{page_id}"),
        &[],
        &json!({
            "data": {
                "subscriberEmail": { "_type": "Email", "value": "signe@nordic.test" },
                "language": "da",
                "statusPageResources": [{ "_id": res_id }]
            }
        }),
    )
    .await?;
    assert_eq!(sub_resp.status, StatusCode::OK, "{}", sub_resp.text()?);
    let sub_id = sub_resp.json()?["subscriberId"]
        .as_str()
        .ok_or("subscriberId")?
        .to_string();

    // Confirmation link must be a full absolute URL (never bare `/status-page/...`).
    let msgs = notifier.messages();
    assert_eq!(msgs.len(), 1);
    assert!(
        msgs[0].action_url.starts_with("https://")
            && msgs[0].action_url.contains(&format!(
                "/status-page/{page_id}/confirm-subscription/{sub_id}"
            )),
        "unexpected action_url: {}",
        msgs[0].action_url
    );
    assert_eq!(msgs[0].language.as_deref(), Some("da"));

    // Non-Node language codes (e.g. "pl", "tr", "vi") are rejected, while "zh-TW" and "nb" -> "no" succeed.
    let bad_lang = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/subscribe/{page_id}"),
        &[],
        &json!({ "data": { "subscriberEmail": "pl@nordic.test", "language": "pl" } }),
    )
    .await?;
    assert_eq!(bad_lang.status, StatusCode::BAD_REQUEST);

    // 2. get-subscription returns `statusPageResources`, `isSubscriptionConfirmed`, and `no-store`.
    let stored = store
        .get_subscriber_full(&sub_id)
        .await?
        .ok_or("missing sub")?;
    let token = stored.record.unsubscribe_token.clone();
    let get_sub = send(
        &router,
        Method::POST,
        &format!("/api/status-page/get-subscription/{page_id}/{sub_id}/{token}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(get_sub.status, StatusCode::OK);
    assert!(get_sub
        .header("cache-control")
        .unwrap_or("")
        .contains("no-store"));
    let get_body = get_sub.json()?;
    assert_eq!(get_body["statusPageResources"][0]["_id"], res_id);
    assert_eq!(get_body["isSubscriptionConfirmed"], false);

    // 3. update-subscription with `{ "data": { ... } }` envelope applies changes,
    //    while an empty/unrecognized payload is refused with 400 (never silent no-op).
    let empty_upd = send_json(
        &router,
        Method::PUT,
        &format!("/api/status-page/update-subscription/{page_id}/{sub_id}/{token}"),
        &[],
        &json!({ "data": { "unknownField": true } }),
    )
    .await?;
    assert_eq!(empty_upd.status, StatusCode::BAD_REQUEST);

    let ok_upd = send_json(
        &router,
        Method::PUT,
        &format!("/api/status-page/update-subscription/{page_id}/{sub_id}/{token}"),
        &[],
        &json!({
            "data": {
                "isSubscribedToAllResources": false,
                "statusPageResources": [{ "_id": res_id }],
                "language": "nb-NO"
            }
        }),
    )
    .await?;
    assert_eq!(ok_upd.status, StatusCode::OK, "{}", ok_upd.text()?);
    let updated = store
        .get_subscriber_full(&sub_id)
        .await?
        .ok_or("missing updated sub")?;
    assert_eq!(updated.language.as_deref(), Some("no"));

    // 4. `showSubscriberPageOnStatusPage = false` refuses subscribe & manage-subscription.
    let disabled_page = Uuid::new_v4().to_string();
    store.seed_status_page(StatusPageRecord {
        id: disabled_page.clone(),
        project_id: project_id.clone(),
        name: "Closed Subs".to_string(),
        is_public: true,
        ..StatusPageRecord::default()
    });
    store.seed_subscriber_policy(StatusPageSubscriberPolicy {
        status_page_id: disabled_page.clone(),
        project_id: project_id.clone(),
        page_title: "Closed Subs".to_string(),
        show_subscriber_page_on_status_page: false,
        ..StatusPageSubscriberPolicy::default()
    });
    let closed_resp = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/subscribe/{disabled_page}"),
        &[],
        &json!({ "data": { "subscriberEmail": "a@nordic.test" } }),
    )
    .await?;
    assert_eq!(closed_resp.status, StatusCode::BAD_REQUEST);

    // 5. Private status page `/resources/:page/:sub/:token` works with subscriber token alone
    //    WITHOUT a private status page session cookie (#14445 Finding 5)!
    let priv_page = Uuid::new_v4().to_string();
    let priv_sub_id = Uuid::new_v4().to_string();
    let priv_token = "b".repeat(64);
    store.seed_status_page(StatusPageRecord {
        id: priv_page.clone(),
        project_id: project_id.clone(),
        name: "Private Subs Page".to_string(),
        is_public: false,
        ..StatusPageRecord::default()
    });
    store.seed_status_page_content(
        &priv_page,
        StatusPageContent {
            resources: vec![json!({ "_id": res_id, "displayName": "Private API" })],
            ..StatusPageContent::default()
        },
    );
    store
        .upsert_subscriber_full(StatusPageSubscriberFull::from_record(
            StatusPageSubscriberRecord {
                id: priv_sub_id.clone(),
                status_page_id: priv_page.clone(),
                project_id,
                subscriber_email: Some("member@nordic.test".to_string()),
                unsubscribe_token: priv_token.clone(),
                is_confirmed: true,
                is_unsubscribed: false,
                subscribed_resource_ids: vec![res_id.clone()],
            },
        ))
        .await?;
    let priv_res_resp = send(
        &router,
        Method::POST,
        &format!("/api/status-page/resources/{priv_page}/{priv_sub_id}/{priv_token}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(priv_res_resp.status, StatusCode::OK);
    assert!(priv_res_resp
        .header("cache-control")
        .unwrap_or("")
        .contains("no-store"));
    let priv_res_body = priv_res_resp.json()?;
    assert_eq!(priv_res_body["count"], 1);
    assert_eq!(priv_res_body["data"][0]["_id"], res_id);

    Ok(())
}

/// What a page sends to a contact that a visitor names is counted, per client and per contact
/// (`PublicMessageRateLimit`): a sign-up's confirmation, and a subscription's manage link,
/// asked for with any address - the same answer whether or not it is subscribed.
#[tokio::test]
async fn a_status_page_sends_a_contact_only_so_many_messages() -> TestResult {
    let notifier = Arc::new(RecordingSubscriberNotifier::default());
    let (mut platform, store) = common::platform_parts();
    platform.config.subscriber_message_limits = SubscriberMessageLimits {
        sign_ups: (4, 2),
        manage_links: (3, 2),
        ..SubscriberMessageLimits::default()
    };
    let platform =
        platform.with_subscriber_notifier(Arc::clone(&notifier) as Arc<dyn SubscriberNotifier>);
    let router = common::router(Arc::new(platform));
    let mut pages = Vec::new();
    for _ in 0..5 {
        let page_id = Uuid::new_v4().to_string();
        store.seed_status_page(StatusPageRecord {
            id: page_id.clone(),
            project_id: page_id.clone(),
            name: "Acme Cloud".to_string(),
            is_public: true,
            ..StatusPageRecord::default()
        });
        store.seed_subscriber_policy(StatusPageSubscriberPolicy {
            status_page_id: page_id.clone(),
            project_id: page_id.clone(),
            page_title: "Acme Cloud".to_string(),
            enable_email_subscribers: true,
            show_subscriber_page_on_status_page: true,
            ..StatusPageSubscriberPolicy::default()
        });
        pages.push(page_id);
    }
    let ask = |route: &str, page: &str, from: &str, contact: serde_json::Value| {
        let path = format!("/api/status-page/{route}/{page}");
        let from = from.to_string();
        let router = router.clone();
        async move {
            let headers = [("x-forwarded-for", from.as_str())];
            let answer = send_json(&router, Method::POST, &path, &headers, &contact).await?;
            let body = answer.json()?;
            TestResult::Ok((answer.status, body["message"].clone()))
        }
    };
    let email = |address: &str| json!({ "subscriberEmail": address });
    let sign_up_contact =
        "Too many sign-ups for this email address in the last hour. Please try again later.";
    let sign_up_client =
        "Too many sign-ups from your network. Please wait a few minutes and try again.";
    let manage_contact = "Too many links asked for this email address in the last hour. Please use the latest one, or try again later.";

    // One address signs up twice; a third time it is refused, from anywhere (including Gmail dot/+tag variants).
    for page in &pages[0..2] {
        let (status, _) = ask("subscribe", page, "203.0.113.7", email("ada@example.com")).await?;
        assert_eq!(status, StatusCode::OK);
    }
    let (status, message) = ask(
        "subscribe",
        &pages[2],
        "198.51.100.9",
        email("ada+tag@example.com"),
    )
    .await?;
    assert_eq!(
        (status, message.as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some(sign_up_contact))
    );
    assert_eq!(notifier.messages().len(), 2);

    // One client signs up four contacts; a fifth is refused.
    for (page, address) in pages[0..2]
        .iter()
        .zip(["bea@example.com", "cy@example.com"])
    {
        let (status, _) = ask("subscribe", page, "203.0.113.7", email(address)).await?;
        assert_eq!(status, StatusCode::OK, "{address}");
    }
    let (status, message) = ask(
        "subscribe",
        &pages[3],
        "203.0.113.7",
        email("di@example.com"),
    )
    .await?;
    assert_eq!(
        (status, message.as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some(sign_up_client))
    );
    assert_eq!(notifier.messages().len(), 4);

    // A manage link is counted whether or not the address is subscribed, and says the same.
    for address in ["ada@example.com", "nobody@example.com"] {
        let from = format!("192.0.2.{}", address.len());
        for _ in 0..2 {
            let (status, _) = ask("manage-subscription", &pages[0], &from, email(address)).await?;
            assert_eq!(status, StatusCode::OK, "{address}");
        }
        let (status, message) =
            ask("manage-subscription", &pages[0], &from, email(address)).await?;
        assert_eq!(
            (status, message.as_str()),
            (StatusCode::TOO_MANY_REQUESTS, Some(manage_contact)),
            "{address}"
        );
    }
    Ok(())
}

/// Every sign-up from a network counts, also one that is refused: a refusal tells whether an
/// address is subscribed, and is given only so often. The contact of a refused sign-up gets its
/// own count back.
#[tokio::test]
async fn a_refused_sign_up_counts_for_its_network_and_not_for_its_contact() -> TestResult {
    let (mut platform, store) = common::platform_parts();
    // A hundred seconds before the end of a quarter of an hour.
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    platform.rate_limit_store = Arc::new(InMemoryRateLimitStore::with_clock(clock));
    let router = common::router(Arc::new(platform));
    let pages = [Uuid::new_v4().to_string(), Uuid::new_v4().to_string()];
    for page in &pages {
        store.seed_status_page(StatusPageRecord {
            id: page.clone(),
            project_id: page.clone(),
            name: "Acme Cloud".to_string(),
            is_public: true,
            ..StatusPageRecord::default()
        });
        store.seed_subscriber_policy(StatusPageSubscriberPolicy {
            status_page_id: page.clone(),
            project_id: page.clone(),
            page_title: "Acme Cloud".to_string(),
            enable_email_subscribers: true,
            enable_webhook_subscribers: true,
            show_subscriber_page_on_status_page: true,
            ..StatusPageSubscriberPolicy::default()
        });
    }
    store
        .upsert_subscriber_full(StatusPageSubscriberFull::from_record(
            StatusPageSubscriberRecord {
                id: Uuid::new_v4().to_string(),
                status_page_id: pages[0].clone(),
                project_id: pages[0].clone(),
                subscriber_email: Some("ada@example.com".to_string()),
                unsubscribe_token: "0".repeat(64),
                is_confirmed: true,
                is_unsubscribed: false,
                subscribed_resource_ids: Vec::new(),
            },
        ))
        .await?;
    let sign_up = |page: &str, network: &str, contact: &serde_json::Value| {
        let path = format!("/api/status-page/subscribe/{page}");
        let (router, network, contact) = (router.clone(), network.to_string(), contact.clone());
        async move {
            let headers = [("x-forwarded-for", network.as_str())];
            let answer = send_json(&router, Method::POST, &path, &headers, &contact).await?;
            let retry_after = answer.header("retry-after").map(str::to_string);
            let message = answer.json()?["message"].as_str().map(str::to_string);
            TestResult::Ok((answer.status, message, retry_after))
        }
    };

    let ada = json!({ "subscriberEmail": "ada@example.com" });
    let webhook = json!({ "subscriberWebhook": "https://10.0.0.5/hook" });
    for (network, contact, refusal) in [
        (
            "203.0.113.7",
            &webhook,
            "Webhook URL points to a private network address and is not allowed. Use a webhook URL on the public internet.",
        ),
        ("203.0.113.8", &ada, ALREADY_SUBSCRIBED_MESSAGE),
    ] {
        for nth in 1..=60 {
            let answer = sign_up(&pages[0], network, contact).await?;
            let refused = (StatusCode::BAD_REQUEST, Some(refusal.to_string()), None);
            assert_eq!(answer, refused, "sign-up {nth}");
        }
        let too_many =
            "Too many sign-ups from your network. Please wait a few minutes and try again.";
        assert_eq!(
            sign_up(&pages[0], network, contact).await?,
            (
                StatusCode::TOO_MANY_REQUESTS,
                Some(too_many.to_string()),
                Some("100".to_string())
            )
        );
    }
    // An address may sign up ten times an hour: Ada's sixty refused ones do not count.
    let (status, message, _) = sign_up(&pages[1], "198.51.100.9", &ada).await?;
    assert_eq!(status, StatusCode::OK, "{message:?}");
    Ok(())
}

#[derive(Debug)]
struct DownRateLimitStore;

#[async_trait::async_trait]
impl RateLimitStore for DownRateLimitStore {
    fn now_ms(&self) -> u64 {
        1_700_000_000_000
    }
    async fn get_count(&self, _key: &str) -> Result<u64, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable("down".to_string()))
    }
    async fn increment_by(
        &self,
        _key: &str,
        _by: u64,
        _ttl: u64,
    ) -> Result<u64, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable("down".to_string()))
    }
    async fn decrement_by(
        &self,
        _key: &str,
        _by: u64,
        _ttl: u64,
    ) -> Result<u64, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable("down".to_string()))
    }
    async fn check_and_add_distinct(
        &self,
        _key: &str,
        _member: Option<&str>,
        _ip: Option<&str>,
        _limit: u64,
        _ttl: u64,
        _window_secs: u64,
    ) -> Result<DistinctRefusal, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable("down".to_string()))
    }
    async fn claim_once(
        &self,
        _key: &str,
        _value: &str,
        _ttl: u64,
    ) -> Result<bool, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable("down".to_string()))
    }
}

/// Text messages share a tighter per-IP budget across sign-ups and manage links under Node's
/// `pubmsg:rl:` keys, IPv6 `/64` clients are grouped together, SMS fails closed (503) when the
/// store is unavailable, and form follow-up "add person" enforces `FormFollowUpInvite` with
/// contact give-back when adding fails (`#14689`).
#[tokio::test]
async fn text_message_per_ip_ipv6_fail_closed_and_form_follow_up_limits() -> TestResult {
    const NOW_MS: u64 = 1_700_000_000_000;
    const QUARTER_WINDOW: u64 = NOW_MS / (900 * 1000);
    let clock = Arc::new(ManualClock::new(NOW_MS));
    let rl_store = Arc::new(InMemoryRateLimitStore::with_clock(clock));
    let (mut platform, store) = common::platform_parts();
    platform.config.subscriber_message_limits = SubscriberMessageLimits {
        client_window_secs: 900,
        contact_window_secs: 3600,
        text_messages_per_ip: 2,
        sign_ups: (10, 10),
        manage_links: (10, 10),
    };
    platform.rate_limit_store = rl_store.clone();
    platform.message_limits = Arc::new(MessageLimits::new(
        rl_store.clone(),
        MessageLimitConfig {
            client_window_seconds: 900,
            address_window_seconds: 3600,
            limits: HashMap::from([(MessageKind::FormFollowUpInvite, (3, 2))]),
            ..MessageLimitConfig::default()
        },
        ClientIpResolver::default(),
    ));
    let router = common::router(Arc::new(platform));

    let page_id = Uuid::new_v4().to_string();
    store.seed_status_page(StatusPageRecord {
        id: page_id.clone(),
        project_id: page_id.clone(),
        name: "SMS Status".to_string(),
        is_public: true,
        ..StatusPageRecord::default()
    });
    store.seed_subscriber_policy(StatusPageSubscriberPolicy {
        status_page_id: page_id.clone(),
        project_id: page_id.clone(),
        page_title: "SMS Status".to_string(),
        enable_email_subscribers: true,
        enable_sms_subscribers: true,
        show_subscriber_page_on_status_page: true,
        ..StatusPageSubscriberPolicy::default()
    });

    // 1. Shared per-IP text-message budget across sign-ups and manage links (limit = 2).
    let sub_path = format!("/api/status-page/subscribe/{page_id}");
    let manage_path = format!("/api/status-page/manage-subscription/{page_id}");
    let r1 = send_json(
        &router,
        Method::POST,
        &sub_path,
        &[("x-forwarded-for", "198.51.100.10")],
        &json!({ "subscriberPhone": "+14155550101" }),
    )
    .await?;
    assert_eq!(r1.status, StatusCode::OK);
    let r2 = send_json(
        &router,
        Method::POST,
        &manage_path,
        &[("x-forwarded-for", "198.51.100.10")],
        &json!({ "subscriberPhone": "+14155550102" }),
    )
    .await?;
    assert_eq!(r2.status, StatusCode::OK);

    // Verify Node's exact Redis/Valkey key format for text messages and manage links.
    let text_key = format!("pubmsg:rl:text:c:198.51.100.10:{QUARTER_WINDOW}");
    assert_eq!(rl_store.get_count(&text_key).await?, 2);
    let manage_client_key =
        format!("pubmsg:rl:status-page-manage-link:c:198.51.100.10:{QUARTER_WINDOW}");
    assert_eq!(rl_store.get_count(&manage_client_key).await?, 1);

    // Third text message from the same IP is refused with Node's exact text-message words.
    let r3 = send_json(
        &router,
        Method::POST,
        &sub_path,
        &[("x-forwarded-for", "198.51.100.10")],
        &json!({ "subscriberPhone": "+14155550103" }),
    )
    .await?;
    assert_eq!(r3.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(r3.header("retry-after").is_some());
    assert_eq!(
        r3.json()?["message"],
        "Too many sign-ups by text message from your network. Please wait a few minutes and try again."
    );
    let r4 = send_json(
        &router,
        Method::POST,
        &manage_path,
        &[("x-forwarded-for", "198.51.100.10")],
        &json!({ "subscriberPhone": "+14155550104" }),
    )
    .await?;
    assert_eq!(r4.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        r4.json()?["message"],
        "Too many links asked for by text message from your network. Please wait a few minutes and try again."
    );

    // 2. IPv6 /64 grouping: 10 distinct addresses in 2001:db8::/64 get 2 text messages each (20 total);
    //    rotating to an 11th address in the same /64 is refused.
    for host in 1..=20u16 {
        let addr = format!("2001:db8::{host:x}");
        let phone = format!("+14155551{:03}", host);
        let resp = send_json(
            &router,
            Method::POST,
            &manage_path,
            &[("x-forwarded-for", addr.as_str())],
            &json!({ "subscriberPhone": phone }),
        )
        .await?;
        assert_eq!(resp.status, StatusCode::OK, "host={host}");
    }
    let ipv6_refused = send_json(
        &router,
        Method::POST,
        &manage_path,
        &[("x-forwarded-for", "2001:db8::15")],
        &json!({ "subscriberPhone": "+14155551999" }),
    )
    .await?;
    assert_eq!(ipv6_refused.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        ipv6_refused.json()?["message"],
        "Too many links asked for by text message from your network. Please wait a few minutes and try again."
    );

    // 3. When the rate-limit store is unreachable, SMS fails closed (503) while email fails open.
    let (mut down_platform, down_store) = common::platform_parts();
    down_platform.rate_limit_store = Arc::new(DownRateLimitStore);
    down_store.seed_status_page(StatusPageRecord {
        id: page_id.clone(),
        project_id: page_id.clone(),
        name: "SMS Status".to_string(),
        is_public: true,
        ..StatusPageRecord::default()
    });
    down_store.seed_subscriber_policy(StatusPageSubscriberPolicy {
        status_page_id: page_id.clone(),
        project_id: page_id.clone(),
        page_title: "SMS Status".to_string(),
        enable_email_subscribers: true,
        enable_sms_subscribers: true,
        show_subscriber_page_on_status_page: true,
        ..StatusPageSubscriberPolicy::default()
    });
    let down_router = common::router(Arc::new(down_platform));
    let sms_down = send_json(
        &down_router,
        Method::POST,
        &sub_path,
        &[("x-forwarded-for", "198.51.100.55")],
        &json!({ "subscriberPhone": "+14155550199" }),
    )
    .await?;
    assert_eq!(sms_down.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        sms_down.json()?["message"],
        "Sign-ups by text message cannot be accepted right now. Please try again in a few minutes."
    );
    let sms_manage_down = send_json(
        &down_router,
        Method::POST,
        &manage_path,
        &[("x-forwarded-for", "198.51.100.55")],
        &json!({ "subscriberPhone": "+14155550199" }),
    )
    .await?;
    assert_eq!(sms_manage_down.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        sms_manage_down.json()?["message"],
        "Links cannot be sent by text message right now. Please try again in a few minutes."
    );
    let email_down = send_json(
        &down_router,
        Method::POST,
        &sub_path,
        &[("x-forwarded-for", "198.51.100.55")],
        &json!({ "subscriberEmail": "failopen@example.com" }),
    )
    .await?;
    assert_eq!(email_down.status, StatusCode::OK);

    // 4. Form follow-up "add person" enforces FormFollowUpInvite per-contact (2) & per-IP (3)
    //    limits and gives the target email's contact count back when adding fails.
    let project_id = Uuid::new_v4().to_string();
    let form_id = Uuid::new_v4().to_string();
    let share_key = "followup-rl-key";
    store.seed_form(FormRecord {
        id: form_id.clone(),
        project_id: project_id.clone(),
        title: "Support Form".to_string(),
        share_key: share_key.to_string(),
        is_enabled: true,
        require_sign_in: false,
        ..FormRecord::default()
    });
    store.seed_form_security_settings(
        &form_id,
        FormSecuritySettings {
            enable_follow_ups: true,
            ..FormSecuritySettings::default()
        },
    );
    let mut sub_creds = Vec::new();
    for i in 0..4 {
        let record_id = Uuid::new_v4().to_string();
        let owner_follower_id = Uuid::new_v4().to_string();
        let owner_token = format!("{:064x}", i + 1);
        let mut followers = BTreeMap::new();
        followers.insert(owner_follower_id.clone(), format!("owner{i}@example.com"));
        store
            .create_follow_up(FormFollowUpRecord {
                record_id: record_id.clone(),
                record_type: "incident".to_string(),
                form_id: form_id.clone(),
                project_id: project_id.clone(),
                submitter_email: format!("owner{i}@example.com"),
                answers: json!({}),
                followers,
                replies: Vec::new(),
            })
            .await?;
        store
            .set_follow_up_follower_token(&owner_follower_id, &owner_token)
            .await?;
        sub_creds.push(format!("{owner_follower_id}-{owner_token}"));
    }

    let people_path = format!("/api/form/public/{share_key}/follow-up/people");
    let form_origin = "https://oneuptime.com";
    // Failed add (bad credential) must give back the target contact's allowance.
    let bad_tok = send_json(
        &router,
        Method::POST,
        &people_path,
        &[("origin", form_origin), ("x-forwarded-for", "192.0.2.70")],
        &json!({
            "access": { "credential": format!("{}-{}", Uuid::new_v4(), "0".repeat(64)) },
            "email": "guest@example.com",
        }),
    )
    .await?;
    assert_eq!(bad_tok.status, StatusCode::NOT_FOUND);

    // Now two valid adds of guest@example.com succeed (limit = 2 per contact), proving give-back worked!
    for (idx, ip) in [(0usize, "192.0.2.71"), (1usize, "192.0.2.72")] {
        let resp = send_json(
            &router,
            Method::POST,
            &people_path,
            &[("origin", form_origin), ("x-forwarded-for", ip)],
            &json!({
                "access": { "credential": sub_creds[idx] },
                "email": "guest@example.com",
            }),
        )
        .await?;
        assert_eq!(resp.status, StatusCode::OK, "idx={idx}");
    }
    // Third add of guest@example.com from a different IP hits per-contact limit.
    let contact_refused = send_json(
        &router,
        Method::POST,
        &people_path,
        &[("origin", form_origin), ("x-forwarded-for", "192.0.2.73")],
        &json!({
            "access": { "credential": sub_creds[2] },
            "email": "guest+alias@example.com",
        }),
    )
    .await?;
    assert_eq!(contact_refused.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(contact_refused.header("retry-after").is_some());
    assert_eq!(
        contact_refused.json()?["message"],
        "Too many requests added this email address in the last hour. Please try again later."
    );

    // One client IP adding 3 different people succeeds; 4th hits per-IP limit (3).
    for (idx, addr) in [
        (0usize, "p1@example.com"),
        (1usize, "p2@example.com"),
        (2usize, "p3@example.com"),
    ] {
        let resp = send_json(
            &router,
            Method::POST,
            &people_path,
            &[("origin", form_origin), ("x-forwarded-for", "192.0.2.80")],
            &json!({
                "access": { "credential": sub_creds[idx] },
                "email": addr,
            }),
        )
        .await?;
        assert_eq!(resp.status, StatusCode::OK, "addr={addr}");
    }
    let ip_refused = send_json(
        &router,
        Method::POST,
        &people_path,
        &[("origin", form_origin), ("x-forwarded-for", "192.0.2.80")],
        &json!({
            "access": { "credential": sub_creds[3] },
            "email": "p4@example.com",
        }),
    )
    .await?;
    assert_eq!(ip_refused.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(ip_refused.header("retry-after").is_some());
    assert_eq!(
        ip_refused.json()?["message"],
        "Too many people added from your network. Please wait a few minutes and try again."
    );
    Ok(())
}

#[tokio::test]
async fn r2_t3_11_update_subscription_preserves_unsubscribed_at_and_never_resurrects_soft_deleted_subscriber(
) -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let config = PlatformConfig::default();
    let pg_store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = Arc::new(PlatformDomainState::with_components(
        config,
        Arc::clone(&pg_store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
    ));
    let router = common::router(Arc::clone(&state));

    let project_id = Uuid::new_v4();
    let page_id = Uuid::new_v4();
    let resource_id = Uuid::new_v4();
    let sub_id = Uuid::new_v4();
    let token = "b".repeat(64);

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Acme', $2, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("acme-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "StatusPage" (
               "_id", "version", "projectId", "name", "slug",
               "isPublicStatusPage", "isArchived", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Acme Status', $3, true, false, NOW(), NOW())"#,
    )
    .bind(page_id)
    .bind(project_id)
    .bind(format!("sp-{}", page_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "StatusPageResource" (
               "_id", "version", "projectId", "statusPageId", "displayName", "order",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'API', 1, 'System', NOW(), NOW())"#,
    )
    .bind(resource_id)
    .bind(project_id)
    .bind(page_id)
    .execute(&pool)
    .await?;

    let initial_sub = StatusPageSubscriberFull::from_record(StatusPageSubscriberRecord {
        id: sub_id.to_string(),
        status_page_id: page_id.to_string(),
        project_id: project_id.to_string(),
        subscriber_email: Some("reader@acme.test".to_string()),
        unsubscribe_token: token.clone(),
        is_confirmed: true,
        is_unsubscribed: false,
        subscribed_resource_ids: Vec::new(),
    });
    pg_store.upsert_subscriber_full(initial_sub.clone()).await?;

    let update_path = format!("/api/status-page/update-subscription/{page_id}/{sub_id}/{token}");

    // 1. PUT { "isUnsubscribed": true } MUST preserve non-null unsubscribedAt in PostgreSQL.
    let resp1 = send_json(
        &router,
        Method::PUT,
        &update_path,
        &[],
        &json!({ "isUnsubscribed": true }),
    )
    .await?;
    assert_eq!(resp1.status, StatusCode::OK);
    let (is_unsub_1, unsub_at_1): (bool, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "isUnsubscribed", "unsubscribedAt" FROM "StatusPageSubscriber" WHERE "_id" = $1"#,
    )
    .bind(sub_id)
    .fetch_one(&pool)
    .await?;
    assert!(is_unsub_1);
    assert!(
        unsub_at_1.is_some(),
        "unsubscribedAt must remain non-null after PUT isUnsubscribed=true"
    );

    // 2. Re-subscribe clears unsubscribedAt; then simultaneous isUnsubscribed=true + resources
    //    preserves non-null unsubscribedAt AND updates resource subscriptions!
    let resp_resub = send_json(
        &router,
        Method::PUT,
        &update_path,
        &[],
        &json!({ "isUnsubscribed": false }),
    )
    .await?;
    assert_eq!(resp_resub.status, StatusCode::OK);
    let unsub_at_cleared: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "unsubscribedAt" FROM "StatusPageSubscriber" WHERE "_id" = $1"#,
    )
    .bind(sub_id)
    .fetch_one(&pool)
    .await?;
    assert!(unsub_at_cleared.is_none());

    let resp_both = send_json(
        &router,
        Method::PUT,
        &update_path,
        &[],
        &json!({
            "isUnsubscribed": true,
            "subscribedResourceIds": [resource_id.to_string()],
        }),
    )
    .await?;
    assert_eq!(resp_both.status, StatusCode::OK);
    let (is_unsub_2, unsub_at_2): (bool, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "isUnsubscribed", "unsubscribedAt" FROM "StatusPageSubscriber" WHERE "_id" = $1"#,
    )
    .bind(sub_id)
    .fetch_one(&pool)
    .await?;
    assert!(is_unsub_2);
    assert!(
        unsub_at_2.is_some(),
        "unsubscribedAt must remain non-null when combined with preference update"
    );

    // 3. Soft-delete followed by stale upsert MUST NOT resurrect the soft-deleted subscriber!
    pg_store.soft_delete_subscriber(&sub_id.to_string()).await?;
    pg_store.upsert_subscriber_full(initial_sub).await?;
    let deleted_at: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "deletedAt" FROM "StatusPageSubscriber" WHERE "_id" = $1"#)
            .bind(sub_id)
            .fetch_one(&pool)
            .await?;
    assert!(
        deleted_at.is_some(),
        "stale upsert must NOT clear deletedAt or resurrect a soft-deleted subscriber"
    );
    assert!(pg_store
        .get_subscriber_full(&sub_id.to_string())
        .await?
        .is_none());

    pool.close().await;
    drop(db);
    Ok(())
}

/// Regression tests for `#16571` (`R3-T3-11`):
/// 1. `get_subscription` includes `subscriberWebhook`.
/// 2. `subscribe` enforces `allowSubscribersToChooseResources` & `allowSubscribersToChooseEventTypes`.
/// 3. `get_subscription` & `update_subscription` refuse blocked-project and archived status pages.
///    One with `showSubscriberPageOnStatusPage = false` takes nobody new, but whoever the team
///    subscribed reaches their subscription through the link of each email they get (#12474).
/// 4. `manage_subscription` enforces per-channel `enable*Subscribers` toggles.
#[tokio::test]
async fn subscriber_routes_enforce_webhook_field_choice_flags_page_gates_and_channel_toggles(
) -> TestResult {
    let project_id = Uuid::new_v4().to_string();
    let page_id = Uuid::new_v4().to_string();
    let res_id = Uuid::new_v4().to_string();
    let (platform, store) = common::platform_parts();
    let router = common::router(Arc::new(platform));

    store.seed_status_page(StatusPageRecord {
        id: page_id.clone(),
        project_id: project_id.clone(),
        name: "Gated Status".to_string(),
        is_public: true,
        ..StatusPageRecord::default()
    });
    store.seed_status_page_content(
        &page_id,
        StatusPageContent {
            resources: vec![json!({ "_id": res_id, "displayName": "API" })],
            ..StatusPageContent::default()
        },
    );
    store.seed_status_page_master_page(StatusPageMasterPageRecord {
        id: page_id.clone(),
        project_id: project_id.clone(),
        name: "Gated Status".to_string(),
        is_public_status_page: true,
        allow_subscribers_to_choose_resources: false,
        allow_subscribers_to_choose_event_types: false,
        ..StatusPageMasterPageRecord::default()
    });
    store.seed_subscriber_policy(StatusPageSubscriberPolicy {
        status_page_id: page_id.clone(),
        project_id: project_id.clone(),
        page_title: "Gated Status".to_string(),
        show_subscriber_page_on_status_page: true,
        enable_email_subscribers: true,
        enable_sms_subscribers: false,
        enable_slack_subscribers: false,
        enable_microsoft_teams_subscribers: false,
        enable_webhook_subscribers: false,
        ..StatusPageSubscriberPolicy::default()
    });

    // 1. Choosing resources or event types when disallowed is refused on subscribe.
    let res_refused = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/subscribe/{page_id}"),
        &[],
        &json!({
            "subscriberEmail": "choice@acme.test",
            "statusPageResources": [{ "_id": res_id }]
        }),
    )
    .await?;
    assert_eq!(res_refused.status, StatusCode::BAD_REQUEST);
    let ev_refused = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/subscribe/{page_id}"),
        &[],
        &json!({
            "subscriberEmail": "choice@acme.test",
            "statusPageEventTypes": ["Incident"]
        }),
    )
    .await?;
    assert_eq!(ev_refused.status, StatusCode::BAD_REQUEST);

    // 2. manage-subscription refuses disabled channels (SMS, Slack, Teams, Webhook) while allowing Email.
    for payload in [
        json!({ "subscriberPhone": "+14155550100" }),
        json!({ "slackWorkspaceName": "AcmeSlack" }),
        json!({ "microsoftTeamsWorkspaceName": "AcmeTeams" }),
        json!({ "subscriberWebhook": "https://hooks.example.test/status" }),
    ] {
        let resp = send_json(
            &router,
            Method::POST,
            &format!("/api/status-page/manage-subscription/{page_id}"),
            &[],
            &payload,
        )
        .await?;
        assert_eq!(
            resp.status,
            StatusCode::BAD_REQUEST,
            "disabled channel must be refused on manage-subscription for {payload}"
        );
    }
    let email_ok = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/manage-subscription/{page_id}"),
        &[],
        &json!({ "subscriberEmail": "choice@acme.test" }),
    )
    .await?;
    assert_eq!(email_ok.status, StatusCode::OK);

    // 3. Seed a webhook subscriber and verify `get_subscription` includes `subscriberWebhook`.
    let sub_id = Uuid::new_v4().to_string();
    let token = "b".repeat(64);
    let mut sub = StatusPageSubscriberFull::from_record(StatusPageSubscriberRecord {
        id: sub_id.clone(),
        status_page_id: page_id.clone(),
        project_id: project_id.clone(),
        subscriber_email: None,
        unsubscribe_token: token.clone(),
        is_confirmed: true,
        is_unsubscribed: false,
        subscribed_resource_ids: Vec::new(),
    });
    sub.subscriber_webhook = Some("https://hooks.acme.test/status".to_string());
    store.upsert_subscriber_full(sub).await?;

    let get_ok = send(
        &router,
        Method::POST,
        &format!("/api/status-page/get-subscription/{page_id}/{sub_id}/{token}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(get_ok.status, StatusCode::OK);
    assert_eq!(
        get_ok.json()?["subscriberWebhook"],
        json!("https://hooks.acme.test/status")
    );

    // 4. `get_subscription` & `update_subscription` refuse blocked-project and archived status
    //    pages.
    let policy = StatusPageSubscriberPolicy {
        status_page_id: page_id.clone(),
        project_id: project_id.clone(),
        page_title: "Gated Status".to_string(),
        enable_webhook_subscribers: true,
        ..StatusPageSubscriberPolicy::default()
    };
    let get_path = format!("/api/status-page/get-subscription/{page_id}/{sub_id}/{token}");
    let update_path = format!("/api/status-page/update-subscription/{page_id}/{sub_id}/{token}");
    for (blocked, archived) in [(true, false), (false, true)] {
        store.seed_subscriber_policy(StatusPageSubscriberPolicy {
            is_project_blocked: blocked,
            is_archived: archived,
            ..policy.clone()
        });
        let g = send(&router, Method::POST, &get_path, &[], None).await?;
        assert_eq!(
            g.status,
            StatusCode::BAD_REQUEST,
            "get_subscription must fail for blocked={blocked} archived={archived}"
        );
        let change = json!({ "isUnsubscribed": true });
        let u = send_json(&router, Method::PUT, &update_path, &[], &change).await?;
        assert_eq!(
            u.status,
            StatusCode::BAD_REQUEST,
            "update_subscription must fail for blocked={blocked} archived={archived}"
        );
    }

    // 5. A page that shows no Subscribe page answers whoever is subscribed all the same: they may
    //    change what they get and leave. It takes nobody new, not even one who left.
    store.seed_subscriber_policy(StatusPageSubscriberPolicy {
        show_subscriber_page_on_status_page: false,
        ..policy
    });
    let held = send(&router, Method::POST, &get_path, &[], None).await?;
    assert_eq!(held.status, StatusCode::OK, "{}", held.text()?);
    for change in [
        json!({ "isSubscribedToReports": false }),
        json!({ "isUnsubscribed": true }),
    ] {
        let changed = send_json(&router, Method::PUT, &update_path, &[], &change).await?;
        assert_eq!(
            changed.status,
            StatusCode::OK,
            "{change}: {}",
            changed.text()?
        );
    }
    let not_open = "Subscribes not enabled for this status page.";
    let again = json!({ "isUnsubscribed": false });
    let again = send_json(&router, Method::PUT, &update_path, &[], &again).await?;
    assert_eq!(again.status, StatusCode::BAD_REQUEST);
    assert_eq!(again.json()?["message"], json!(not_open));
    let someone = json!({ "subscriberEmail": "new@acme.test" });
    for route in ["subscribe", "manage-subscription"] {
        let path = format!("/api/status-page/{route}/{page_id}");
        let refused = send_json(&router, Method::POST, &path, &[], &someone).await?;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{route}");
        assert_eq!(refused.json()?["message"], json!(not_open), "{route}");
    }
    let left = store.get_subscriber_full(&sub_id).await?.ok_or("gone")?;
    assert!(left.record.is_unsubscribed && !left.is_subscribed_to_reports);

    Ok(())
}

#[tokio::test]
async fn a4_t3_09_10_20_project_sms_flag_ssl_domain_subscription_rules_and_manage_subscription_parity(
) -> TestResult {
    // 1. A4-T3-09: Project.enableSmsNotifications = false blocks public SMS signup with visitor-safe refusal.
    let (state, store) = common::platform_parts();
    let project_id = Uuid::new_v4().to_string();
    let page_id = Uuid::new_v4().to_string();
    let recorder = Arc::new(RecordingSubscriberNotifier::default());
    let state = Arc::new(state.with_subscriber_notifier(recorder.clone()));
    store.seed_status_page(StatusPageRecord {
        id: page_id.clone(),
        project_id: project_id.clone(),
        name: "SMS & Manage Status".to_string(),
        is_public: true,
        ..StatusPageRecord::default()
    });
    store.seed_subscriber_policy(StatusPageSubscriberPolicy {
        status_page_id: page_id.clone(),
        project_id: project_id.clone(),
        page_title: "SMS & Manage Status".to_string(),
        enable_sms_subscribers: true,
        enable_project_sms_notifications: false,
        ..StatusPageSubscriberPolicy::default()
    });
    let app = common::router(Arc::clone(&state));
    let sms_refused = send_json(
        &app,
        Method::POST,
        &format!("/api/status-page/subscribe/{page_id}"),
        &[],
        &json!({ "data": { "subscriberPhone": "+15551234567" } }),
    )
    .await?;
    assert_eq!(sms_refused.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        sms_refused.json()?["message"],
        json!("SMS subscribers not enabled for this status page.")
    );

    // 2. A4-T3-20: manage-subscription validation, unsubscribed lookup, oldest-first, single-contact cap = 1.
    store.seed_subscriber_policy(StatusPageSubscriberPolicy {
        status_page_id: page_id.clone(),
        project_id: project_id.clone(),
        page_title: "SMS & Manage Status".to_string(),
        enable_email_subscribers: true,
        enable_sms_subscribers: true,
        enable_project_sms_notifications: true,
        enable_slack_subscribers: true,
        enable_microsoft_teams_subscribers: true,
        enable_webhook_subscribers: true,
        ..StatusPageSubscriberPolicy::default()
    });

    // Zero identifiers -> exact Node message
    let r_empty = send_json(
        &app,
        Method::POST,
        &format!("/api/status-page/manage-subscription/{page_id}"),
        &[],
        &json!({ "data": {} }),
    )
    .await?;
    assert_eq!(r_empty.status, StatusCode::BAD_REQUEST);
    assert!(r_empty.json()?["message"]
        .as_str()
        .unwrap_or("")
        .contains("is required to manage your subscription."));

    // Multiple identifiers -> refused
    let r_multi = send_json(
        &app,
        Method::POST,
        &format!("/api/status-page/manage-subscription/{page_id}"),
        &[],
        &json!({
            "data": {
                "subscriberEmail": "a@example.com",
                "subscriberPhone": "+15551234567"
            }
        }),
    )
    .await?;
    assert_eq!(r_multi.status, StatusCode::BAD_REQUEST);
    assert!(r_multi.json()?["message"]
        .as_str()
        .unwrap_or("")
        .contains("Please provide only one"));

    // Non-string identifier -> refused
    let r_non_str = send_json(
        &app,
        Method::POST,
        &format!("/api/status-page/manage-subscription/{page_id}"),
        &[],
        &json!({ "data": { "subscriberEmail": 12345 } }),
    )
    .await?;
    assert_eq!(r_non_str.status, StatusCode::BAD_REQUEST);
    assert!(r_non_str.json()?["message"]
        .as_str()
        .unwrap_or("")
        .contains("must be text."));

    // Seed TWO email subscribers for the same email: older is UNSUBSCRIBED, newer is active.
    // manage-subscription MUST include unsubscribed rows, order oldest-first, and cap email to 1!
    let older_id = Uuid::new_v4().to_string();
    let newer_id = Uuid::new_v4().to_string();
    let now = Utc::now();
    let mut newer_sub = StatusPageSubscriberFull::from_record(StatusPageSubscriberRecord {
        id: newer_id.clone(),
        status_page_id: page_id.clone(),
        project_id: project_id.clone(),
        subscriber_email: Some("repeat@example.com".to_string()),
        unsubscribe_token: "b".repeat(64),
        is_confirmed: true,
        is_unsubscribed: false,
        subscribed_resource_ids: Vec::new(),
    });
    newer_sub.created_at = Some(now);
    store.upsert_subscriber_full(newer_sub).await?;

    let mut older_sub = StatusPageSubscriberFull::from_record(StatusPageSubscriberRecord {
        id: older_id.clone(),
        status_page_id: page_id.clone(),
        project_id: project_id.clone(),
        subscriber_email: Some("repeat@example.com".to_string()),
        unsubscribe_token: "a".repeat(64),
        is_confirmed: true,
        is_unsubscribed: true,
        subscribed_resource_ids: Vec::new(),
    });
    older_sub.created_at = Some(now - Duration::hours(2));
    store.upsert_subscriber_full(older_sub).await?;

    let r_manage = send_json(
        &app,
        Method::POST,
        &format!("/api/status-page/manage-subscription/{page_id}"),
        &[],
        &json!({ "data": { "subscriberEmail": "repeat@example.com" } }),
    )
    .await?;
    assert_eq!(r_manage.status, StatusCode::OK);
    let sent = recorder.messages();
    assert_eq!(sent.len(), 1, "single-contact email lookup must cap at 1");
    assert_eq!(
        sent[0].subscriber_id, older_id,
        "manage-subscription must return oldest-first and include unsubscribed rows"
    );

    // 3. A4-T3-09 & A4-T3-10 live PG policy assertions:
    //    - Project.enableSmsNotifications read from PG
    //    - The page is linked at its domain with a certificate before one without
    //    - past_due is active, canceled/metered unpaid is inactive
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pg_cfg = PlatformConfig::default();
    let pg_store = PgPlatformStore::new(pool.clone(), &pg_cfg);
    let pg_proj = Uuid::new_v4();
    let pg_page = Uuid::new_v4();
    let pg_dom_unprovisioned = Uuid::new_v4();
    let pg_dom_custom_cert = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "name", "slug", "enableSmsNotifications",
               "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, 'A4 Sub Policy', $2, FALSE, 'past_due', 'active', NOW(), NOW(), 1)"#,
    )
    .bind(pg_proj)
    .bind(format!("a4sub-{}", pg_proj.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPage" (
               "_id", "projectId", "name", "slug", "enableSmsSubscribers",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'A4 Sub Page', $3, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(pg_page)
    .bind(pg_proj)
    .bind(format!("sp-a4sub-{}", pg_page.simple()))
    .execute(&pool)
    .await?;
    let base_dom_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Domain" (
               "_id", "projectId", "domain", "slug", "domainVerificationText", "isVerified",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'example.test', $3, 'oneuptime-verification-a4', TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(base_dom_id)
    .bind(pg_proj)
    .bind(format!("dom-{}", base_dom_id.simple()))
    .execute(&pool)
    .await?;
    // Older domain: CNAME verified, NO SSL provisioned and NO custom cert
    sqlx::query(
        r#"INSERT INTO "StatusPageDomain" (
               "_id", "projectId", "statusPageId", "domainId", "subdomain", "fullDomain",
               "cnameVerificationToken", "isCnameVerified", "isSslProvisioned", "isCustomCertificate",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, $4, 'no-ssl', 'no-ssl.example.test', 'tok1', TRUE, FALSE, FALSE, NOW() - INTERVAL '2 hours', NOW(), 1)"#,
    )
    .bind(pg_dom_unprovisioned)
    .bind(pg_proj)
    .bind(pg_page)
    .bind(base_dom_id)
    .execute(&pool)
    .await?;
    // Newer domain: CNAME verified + custom cert -> MUST be selected!
    sqlx::query(
        r#"INSERT INTO "StatusPageDomain" (
               "_id", "projectId", "statusPageId", "domainId", "subdomain", "fullDomain",
               "cnameVerificationToken", "isCnameVerified", "isSslProvisioned", "isCustomCertificate",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, $4, 'cert', 'cert.example.test', 'tok2', TRUE, FALSE, TRUE, NOW() - INTERVAL '1 hour', NOW(), 1)"#,
    )
    .bind(pg_dom_custom_cert)
    .bind(pg_proj)
    .bind(pg_page)
    .bind(base_dom_id)
    .execute(&pool)
    .await?;

    let policy = pg_store
        .get_status_page_subscriber_policy(&pg_page.to_string())
        .await?
        .ok_or("expected PG subscriber policy")?;
    assert!(!policy.enable_project_sms_notifications);
    let linked = ou_domain_platform::status_pages_forms::status_page_url(
        &pg_cfg,
        &policy.status_page_id,
        &policy.domains,
    );
    assert_eq!(linked, "https://cert.example.test");
    assert!(
        !policy.is_subscription_unpaid,
        "past_due + active metered must be treated as active (not unpaid)"
    );

    // Metered subscription canceled -> MUST be treated as unpaid!
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderMeteredSubscriptionStatus" = 'canceled' WHERE "_id" = $1"#,
    )
    .bind(pg_proj)
    .execute(&pool)
    .await?;
    let policy_unpaid = pg_store
        .get_status_page_subscriber_policy(&pg_page.to_string())
        .await?
        .ok_or("expected PG subscriber policy")?;
    assert!(
        policy_unpaid.is_subscription_unpaid,
        "canceled metered subscription must mark project subscription unpaid"
    );

    Ok(())
}
