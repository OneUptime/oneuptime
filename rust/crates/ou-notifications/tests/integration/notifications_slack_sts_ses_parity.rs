//! Wave 4 end-to-end tests (`#14449`, `#14450`, `#14452`, `#14456`) against live PostgreSQL
//! and local mock Slack, AWS STS, and Amazon SES HTTP servers.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_db_pg::workspace_messaging::{
    WorkspaceChannelNameSource, WorkspaceEventType, WorkspaceMessage, WorkspaceMessageBlocks,
    WorkspaceMessaging, WorkspaceRecord,
};
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::aws_sts::{is_valid_aws_iam_role_arn, AwsCredentials, AwsStsClient};
use ou_notifications::email_senders::{send_team_member_invitation, TeamInvitationEmail};
use ou_notifications::email_service::{
    EmailSendOptions, MailService, MailTransports, OutgoingEmail, ProviderMailTransports,
};
use ou_notifications::email_settings::{
    EmailServer, MailTransportType, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::{EmailEnvelope, EmailRenderSettings};
use ou_notifications::model_hooks::register_model_hooks;
use ou_notifications::router::user_routes::aws_ses_external_id_for_project;
use ou_notifications::slack::{markdown_to_slack_mrkdwn, SlackClient};
use ou_notifications::smtp_egress::EgressPolicy;
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn slack_markdown_to_mrkdwn_preserves_code_and_converts_formatting() {
    let md = "# Outage Alert\n**Database** ~~down~~ on [status](https://status.example.com?a=1&b=2)\n- Check `a < b && **raw**`\n```\n**keep** <raw>\n```\nNotify <@U123> & <script>";
    let mrkdwn = markdown_to_slack_mrkdwn(md);
    assert!(mrkdwn.contains("*Outage Alert*"), "heading: {mrkdwn}");
    assert!(mrkdwn.contains("*Database*"), "bold: {mrkdwn}");
    assert!(mrkdwn.contains("~down~"), "strike: {mrkdwn}");
    assert!(
        mrkdwn.contains("<https://status.example.com?a=1&amp;b=2|status>"),
        "link: {mrkdwn}"
    );
    assert!(
        mrkdwn.contains("• Check `a < b && **raw**`"),
        "inline code preserved: {mrkdwn}"
    );
    assert!(
        mrkdwn.contains("```\n**keep** <raw>\n```"),
        "fenced code preserved: {mrkdwn}"
    );
    assert!(
        mrkdwn.contains("Notify <@U123> &amp; &lt;script&gt;"),
        "slack mention kept & raw html escaped: {mrkdwn}"
    );
}

#[tokio::test]
async fn amazon_ses_sts_assume_role_and_caller_identity_send_with_session_token() -> TestResult {
    let seen_sts_bodies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_ses_headers: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));

    let sts_bodies_ref = Arc::clone(&seen_sts_bodies);
    let ses_headers_ref = Arc::clone(&seen_ses_headers);

    let expected_ext = aws_ses_external_id_for_project("proj-abc");
    let expected_ext_ref = expected_ext.clone();
    let app = Router::new()
        .route(
            "/",
            post(move |body: Bytes| {
                let bodies = Arc::clone(&sts_bodies_ref);
                let expected_ext = expected_ext_ref.clone();
                async move {
                    let text = String::from_utf8_lossy(&body).to_string();
                    bodies.lock().push(text.clone());
                    if text.contains("Action=GetCallerIdentity") {
                        return (
                            StatusCode::OK,
                            "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>111122223333</Account><Arn>arn:aws:iam::111122223333:role/oneuptime-server</Arn></GetCallerIdentityResult></GetCallerIdentityResponse>",
                        );
                    }
                    if text.contains(&format!("ExternalId={expected_ext}")) {
                        (
                            StatusCode::OK,
                            "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIATEMPKEY123</AccessKeyId><SecretAccessKey>temp-secret-key</SecretAccessKey><SessionToken>temp-session-token-xyz</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>",
                        )
                    } else {
                        (
                            StatusCode::FORBIDDEN,
                            "<ErrorResponse><Error><Code>AccessDenied</Code><Message>Not authorized</Message></Error></ErrorResponse>",
                        )
                    }
                }
            }),
        )
        .route(
            "/v2/email/outbound-emails",
            post(move |headers: HeaderMap, _body: Bytes| {
                let captured = Arc::clone(&ses_headers_ref);
                async move {
                    let mut lock = captured.lock();
                    for (k, v) in &headers {
                        if let Ok(vs) = v.to_str() {
                            lock.push((k.as_str().to_ascii_lowercase(), vs.to_owned()));
                        }
                    }
                    (StatusCode::OK, Json(json!({ "MessageId": "ses-msg-42" })))
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let origin = format!("http://{addr}");

    assert!(is_valid_aws_iam_role_arn(
        "arn:aws:iam::123456789012:role/oneuptime-ses"
    ));
    assert!(!is_valid_aws_iam_role_arn("not-an-arn"));

    let sts = AwsStsClient::with_override(
        &origin,
        AwsCredentials {
            access_key_id: "AKIABASEKEY".to_owned(),
            secret_access_key: "base-secret".to_owned(),
            session_token: None,
            expires_at: None,
        },
    );
    let caller_arn = sts.get_caller_identity_arn("us-east-1").await?;
    assert_eq!(
        caller_arn,
        "arn:aws:iam::111122223333:role/oneuptime-server"
    );

    let mut transports = ProviderMailTransports::new(
        Arc::new(LocalCacheBackend::new(16)),
        EgressPolicy::new(false),
    );
    transports.aws_sts = sts;
    transports.amazon_ses_origin = Some(origin.clone());

    let project_ses = EmailServer {
        id: Some(Uuid::new_v4().to_string()),
        transport_type: MailTransportType::AmazonSes,
        from_email: "alerts@acme.example".to_owned(),
        from_name: "Acme".to_owned(),
        aws_region: Some("us-east-1".to_owned()),
        aws_role_arn: Some("arn:aws:iam::123456789012:role/oneuptime-ses".to_owned()),
        aws_role_project_id: Some("proj-abc".to_owned()),
        ..EmailServer::default()
    };

    let transport = transports.transport(&project_ses, None).await?;
    let msg = ou_notifications::email::EmailMessage {
        to: "oncall@acme.example".to_owned(),
        cc: Vec::new(),
        from_email: "alerts@acme.example".to_owned(),
        from_name: Some("Acme".to_owned()),
        reply_to: None,
        subject: "IAM Role Test".to_owned(),
        html: "<p>Hello via SES IAM Role</p>".to_owned(),
        text: Some("Hello via SES IAM Role".to_owned()),
        inline_images: Vec::new(),
        attachments: Vec::new(),
        headers: std::collections::BTreeMap::new(),
        idempotency_key: None,
    };
    let msg_id = transport.send_mail(&msg).await?;
    assert_eq!(msg_id.as_deref(), Some("ses-msg-42"));

    let sts_log = seen_sts_bodies.lock();
    assert!(
        sts_log
            .iter()
            .any(|b| b.contains("Action=AssumeRole") && b.contains("ExternalId=oneuptime-")),
        "STS AssumeRole must pass project ExternalId: {sts_log:?}"
    );
    let ses_hdrs = seen_ses_headers.lock();
    assert!(
        ses_hdrs
            .iter()
            .any(|(k, v)| k == "x-amz-security-token" && v == "temp-session-token-xyz"),
        "SES request must include X-Amz-Security-Token: {ses_hdrs:?}"
    );
    Ok(())
}

#[tokio::test]
async fn live_workspace_messaging_and_enterprise_email_branding_on_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    type SlackCallLog = Arc<Mutex<Vec<(String, Value)>>>;

    let slack_calls: SlackCallLog = Arc::new(Mutex::new(Vec::new()));
    let slack_calls_ref = Arc::clone(&slack_calls);
    let mock_slack = Router::new()
        .route(
            "/api/{method}",
            post(
                move |axum::extract::Path(method): axum::extract::Path<String>,
                      State(calls): State<SlackCallLog>,
                      body: Bytes| async move {
                    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    calls.lock().push((method.clone(), parsed.clone()));
                    match method.as_str() {
                        "conversations.create" => Json(json!({
                            "ok": true,
                            "channel": { "id": "C_NEW_INC", "name": parsed["name"] }
                        })),
                        "chat.postMessage" => Json(json!({
                            "ok": true,
                            "ts": "1700000000.000100",
                            "channel": parsed["channel"]
                        })),
                        "conversations.list" => Json(json!({
                            "ok": true,
                            "channels": [{ "id": "C_GENERAL", "name": "general" }]
                        })),
                        _ => Json(json!({ "ok": true, "members": ["U_BOT"] })),
                    }
                },
            ),
        )
        .route("/health", get(|| async { StatusCode::OK }))
        .with_state(slack_calls_ref);

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_slack).await;
    });

    let mut hooks = ou_db_pg::PgHookRegistry::new();
    register_model_hooks(&mut hooks)?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "wave4-test-secret".to_owned(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));

    // Verify ProjectSMTPConfig hook rejects malformed AWS IAM role ARN on create.
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'Wave4 Tester', $3, $4, $4, 1)"#,
    )
    .bind(user_id)
    .bind(format!("wave4-{user_id}@example.com"))
    .bind(format!("wave4-user-{user_id}"))
    .bind(now)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version") VALUES ($1, 'Wave4 Proj', $2, $3, $3, 1)"#,
    )
    .bind(project_id)
    .bind(format!("wave4-proj-{project_id}"))
    .bind(now)
    .execute(&pool)
    .await?;

    let smtp_table = find_table("ProjectSMTPConfig").ok_or("ProjectSMTPConfig table")?;
    let mut bad_smtp = serde_json::Map::new();
    bad_smtp.insert("projectId".to_owned(), json!(project_id.to_string()));
    bad_smtp.insert("name".to_owned(), json!("Bad SES"));
    bad_smtp.insert("fromEmail".to_owned(), json!("a@b.example"));
    bad_smtp.insert("fromName".to_owned(), json!("Acme"));
    bad_smtp.insert("amazonSesRoleArn".to_owned(), json!("invalid-role-arn"));
    let bad_res = service
        .create(smtp_table, bad_smtp, &InteractionProps::root(), Vec::new())
        .await;
    assert!(
        bad_res.is_err(),
        "Invalid amazonSesRoleArn must be rejected on save"
    );

    // Seed Slack WorkspaceProjectAuthToken via PgService (encrypted authToken).
    let auth_table =
        find_table("WorkspaceProjectAuthToken").ok_or("WorkspaceProjectAuthToken table")?;
    let mut auth_row = serde_json::Map::new();
    auth_row.insert("projectId".to_owned(), json!(project_id.to_string()));
    auth_row.insert("workspaceType".to_owned(), json!("Slack"));
    auth_row.insert("workspaceProjectId".to_owned(), json!("T_WAVE4"));
    auth_row.insert("authToken".to_owned(), json!("xoxb-wave4-token"));
    auth_row.insert("miscData".to_owned(), json!({ "botUserId": "U_BOT" }));
    service
        .create(auth_table, auth_row, &InteractionProps::root(), Vec::new())
        .await?;

    // Seed WorkspaceNotificationRule to create channel & post updates.
    sqlx::query(
        r#"
        INSERT INTO "WorkspaceNotificationRule" (
            "_id", "projectId", "name", "eventType", "workspaceType",
            "notificationRule", "createdAt", "updatedAt", "version"
        ) VALUES ($1, $2, 'Incidents Rule', 'Incident', 'Slack', $3, $4, $4, 1)
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({
        "shouldCreateNewChannel": true,
        "shouldPostToExistingChannel": true,
        "existingChannelNames": "#general",
        "archiveChannelAutomatically": true
    }))
    .bind(now)
    .execute(&pool)
    .await?;

    // Seed IncidentState, IncidentSeverity, and Incident.
    let state_id = Uuid::new_v4();
    let severity_id = Uuid::new_v4();
    sqlx::query(
        r#"
        INSERT INTO "IncidentState" (
            "_id", "projectId", "name", "slug", "color", "order", "isArchived", "createdAt", "updatedAt", "version"
        ) VALUES ($1, $2, 'Investigating', $3, '#ff0000', 1, false, $4, $4, 1)
        "#,
    )
    .bind(state_id)
    .bind(project_id)
    .bind(format!("investigating-{state_id}"))
    .bind(now)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"
        INSERT INTO "IncidentSeverity" (
            "_id", "projectId", "name", "slug", "color", "order", "isArchived", "createdAt", "updatedAt", "version"
        ) VALUES ($1, $2, 'Critical', $3, '#ff0000', 1, false, $4, $4, 1)
        "#,
    )
    .bind(severity_id)
    .bind(project_id)
    .bind(format!("critical-{severity_id}"))
    .bind(now)
    .execute(&pool)
    .await?;
    let incident_id = Uuid::new_v4();
    sqlx::query(
        r#"
        INSERT INTO "Incident" (
            "_id", "projectId", "title", "slug", "description", "incidentNumber",
            "incidentNumberWithPrefix", "currentIncidentStateId", "incidentSeverityId",
            "declaredAt", "createdAt", "updatedAt", "version"
        ) VALUES ($1, $2, 'Checkout outage', $3, '500s on checkout', 42, 'INC-42', $4, $5, $6, $6, $6, 1)
        "#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(format!("checkout-outage-{incident_id}"))
    .bind(state_id)
    .bind(severity_id)
    .bind(now)
    .execute(&pool)
    .await?;

    let slack_client = SlackClient::new(format!("http://{addr}/api"), false);
    let messaging =
        LiveWorkspaceMessaging::new(pool.clone(), Arc::clone(&service), "https://oneuptime.test")
            .with_slack_client(slack_client)
            .with_topic_settle_time(std::time::Duration::ZERO);

    let record = WorkspaceRecord::new(
        project_id.to_string(),
        WorkspaceEventType::Incident,
        incident_id.to_string(),
    );
    let created = messaging
        .open_record_channels(
            &record,
            &WorkspaceChannelNameSource::Numbered {
                number: 42,
                number_with_prefix: Some("INC-42".to_owned()),
            },
            false,
        )
        .await;
    assert_eq!(created.channels.len(), 1);
    assert_eq!(created.channels[0].id, "C_NEW_INC");

    let mut msg = WorkspaceMessage::new(record.clone(), "**Checkout** outage declared");
    msg.blocks.push(WorkspaceMessageBlocks::CreatedCard);
    msg.announces_record = true;
    let posted = messaging.post_message(&msg).await;
    assert_eq!(
        posted.len(),
        2,
        "should post to new record channel + C_GENERAL"
    );

    sqlx::query(r#"UPDATE "Incident" SET "title" = 'Checkout is back' WHERE "_id" = $1"#)
        .bind(incident_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"UPDATE "IncidentState" SET "isAcknowledgedState" = TRUE WHERE "_id" = $1"#)
        .bind(state_id)
        .execute(&pool)
        .await?;
    messaging.refresh_channel_topic(&record).await;
    messaging.refresh_announcement_card(&record).await;
    // Both are done in the background.
    for _ in 0..200 {
        let is_done = {
            let calls = slack_calls.lock();
            let count = |method: &str| calls.iter().filter(|(called, _)| called == method).count();
            count("conversations.setTopic") >= 2 && count("chat.update") >= 2
        };
        if is_done {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    messaging
        .archive_record_channels(&record, "Incident resolved, archiving channel.")
        .await;

    // On-call user groups are kept in step by `workspace_user_groups`, whose own
    // tests (`tests/workspace_user_groups.rs`) pin what Slack and Teams are asked.

    // Workspace summaries are built and sent by ou-workers, whose own tests
    // (`tests/executors/workspace_summaries.rs`) pin what each channel gets.

    let methods: Vec<String> = slack_calls.lock().iter().map(|(m, _)| m.clone()).collect();
    assert!(methods.contains(&"conversations.create".to_owned()));
    assert!(methods.contains(&"chat.postMessage".to_owned()));
    assert!(methods.contains(&"conversations.setTopic".to_owned()));
    assert!(methods.contains(&"chat.update".to_owned()));
    assert!(methods.contains(&"conversations.archive".to_owned()));

    // Verify send_team_member_invitation + MailDeliveryMetrics using an in-memory capture transport.
    #[derive(Debug)]
    struct CaptureTransport(Arc<Mutex<Vec<ou_notifications::email::EmailMessage>>>);
    #[async_trait::async_trait]
    impl ou_notifications::email::MailTransport for CaptureTransport {
        fn provider_name(&self) -> &'static str {
            "capture"
        }

        async fn send_mail(
            &self,
            message: &ou_notifications::email::EmailMessage,
        ) -> Result<Option<String>, ou_notifications::email::EmailError> {
            self.0.lock().push(message.clone());
            Ok(Some("captured-1".to_owned()))
        }
    }
    #[derive(Debug)]
    struct CaptureTransports(Arc<Mutex<Vec<ou_notifications::email::EmailMessage>>>);
    #[async_trait::async_trait]
    impl MailTransports for CaptureTransports {
        async fn transport(
            &self,
            _server: &EmailServer,
            _timeout: Option<std::time::Duration>,
        ) -> Result<
            Box<dyn ou_notifications::email::MailTransport>,
            ou_notifications::email_service::EmailSendError,
        > {
            Ok(Box::new(CaptureTransport(Arc::clone(&self.0))))
        }
        fn server_sendgrid(
            &self,
            _config: &ou_notifications::email_settings::SendGridConfig,
        ) -> Box<dyn ou_notifications::email::MailTransport> {
            Box::new(CaptureTransport(Arc::clone(&self.0)))
        }
    }

    let captured = Arc::new(Mutex::new(Vec::new()));
    let mail = MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(&service))),
        Arc::new(CaptureTransports(Arc::clone(&captured))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_owned(),
    );
    let opts = EmailSendOptions {
        project_id: Some(project_id.to_string()),
        email_server: Some(EmailServer {
            transport_type: MailTransportType::Smtp,
            from_email: "noreply@oneuptime.test".to_owned(),
            from_name: "OneUptime".to_owned(),
            ..EmailServer::default()
        }),
        ..EmailSendOptions::default()
    };
    send_team_member_invitation(
        &mail,
        &TeamInvitationEmail {
            to_email: "newbie@acme.example",
            project_name: "Wave4 Proj",
            register_link: "https://oneuptime.test/accounts/register?email=newbie%40acme.example",
            home_url: "https://oneuptime.test",
            invited_by_name: Some("Alice"),
        },
        &opts,
    )
    .await?;

    // Each email is recorded in `notification.send.count` by the mail service that took it.
    let smtp_sent = [
        ("notification.channel", "email"),
        ("notification.provider", "smtp"),
        ("notification.provider.config", "project"),
        ("notification.on_call_page", "false"),
        ("outcome", "success"),
    ];
    let recorded_before = ou_runtime::app_metrics::notification::SEND_COUNT.sum_of(&smtp_sent);
    mail.send(
        &OutgoingEmail {
            to_email: "bob@acme.example".to_owned(),
            envelope: EmailEnvelope {
                subject: "Hello".to_owned(),
                body: Some("<p>Hi</p>".to_owned()),
                ..EmailEnvelope::default()
            },
            ..OutgoingEmail::default()
        },
        &opts,
    )
    .await?;
    assert_eq!(
        ou_runtime::app_metrics::notification::SEND_COUNT.sum_of(&smtp_sent) - recorded_before,
        1.0
    );
    assert!(ou_runtime::app_metrics::notification::SEND_DURATION.count_of(&smtp_sent) >= 2);
    {
        let sent_msgs = captured.lock();
        assert_eq!(sent_msgs.len(), 2);
        assert!(sent_msgs[0].subject.contains("Wave4 Proj"));
        assert!(sent_msgs[0].html.contains("Wave4 Proj"));
    }

    // Clean up test rows.
    let _ = sqlx::query(r#"DELETE FROM "EmailLog" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "WorkspaceNotificationLog" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "WorkspaceLiveMessage" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "WorkspaceNotificationSummary" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "WorkspaceUserGroup" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "WorkspaceNotificationRule" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "WorkspaceProjectAuthToken" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "Incident" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "Project" WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "User" WHERE "_id" = $1"#)
        .bind(user_id)
        .execute(&pool)
        .await;

    Ok(())
}
