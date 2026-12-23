use super::delivery::*;
use super::event_payload::*;
use super::reports::*;
use super::rollups::*;
use super::*;
use crate::execution::{DeadlineReason, JobDeadline};
use crate::executors::incident_custom_fields::IncidentCustomField;
use crate::executors::support::ExecutorDeps;
use crate::test_helpers::{capture_mail_service, seed_row, test_deps};
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State as AxumState};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use chrono::{Datelike, Duration as ChronoDuration, TimeZone, Timelike};
use ou_config::EnvSource;
use ou_crypto::{decrypt_with_rotation, encrypt, ENCRYPTED_VALUE_PREFIX};
use ou_db_pg::{find_table, InteractionProps};
use ou_i18n::ServerTranslator;
use ou_notifications::email_settings::EmailServer;
use ou_notifications::email_templates::render_email_template;
use ou_notifications::slack::SlackClient;
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use serde_json::json;
use sqlx::{PgPool, Row};
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::Mutex as TokioMutex;

#[test]
fn custom_email_template_escapes_plain_values_and_keeps_safe_html() {
    let mut vars = Map::new();
    vars.insert(
        "incidentTitle".to_string(),
        json!("<script>alert(1)</script>"),
    );
    vars.insert(
        "incidentDescription".to_string(),
        json!("<p><strong>Outage</strong></p>"),
    );
    vars.insert("customFields".to_string(), json!({ "region": "us-east-1" }));
    let safe = HashSet::from(["incidentDescription"]);

    let html = compile_email_body_template(
        "Title: {{ incidentTitle }} Body: {{incidentDescription}} Region: {{ customFields.region }}",
        &vars,
        &safe,
    );
    assert!(
        html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"),
        "{html}"
    );
    assert!(html.contains("<p><strong>Outage</strong></p>"), "{html}");
    assert!(html.contains("Region: us-east-1"), "{html}");

    let plain = compile_plain_template("SMS: {{ incidentTitle }}", &vars);
    assert_eq!(plain, "SMS: <script>alert(1)</script>");
}

/// A custom template sends what Node's compiler filled, and nothing else: the placeholders
/// whose names are letters, digits, underscores and dots - which are the ones read when it is
/// saved, to ask whether its writer may read the incident records it places.
#[test]
fn a_custom_template_is_filled_only_where_its_placeholders_are_read() {
    let mut vars = Map::new();
    let fields = json!({ "on_call": "Sam &amp; Kim", "On Call": "Sam & Kim", "on-call": "Sam" });
    vars.insert("incidentTitle".to_string(), json!("Outage"));
    vars.insert("postedAt".to_string(), Value::Null);
    vars.insert("customFields".to_string(), fields.clone());
    vars.insert("incident".to_string(), json!({ "customFields": fields }));

    for left in [
        "{{customFields.On Call}}",
        "{{incident.customFields.On Call}}",
        "{{ incident.customFields.on-call }}",
        // No variable of this message, and no text of its own.
        "{{episodeTitle}}",
        "{{customFields}}",
        "{{incident.customFields}}",
    ] {
        assert_eq!(compile_plain_template(left, &vars), left);
        assert_eq!(
            compile_email_body_template(left, &vars, &HashSet::new()),
            left
        );
    }
    // A variable without a value is empty.
    assert_eq!(
        compile_plain_template("{{incidentTitle}}{{postedAt}}.", &vars),
        "Outage."
    );
    // A custom field's value is HTML already, so it is not escaped a second time.
    for name in ["incident.customFields.on_call", "customFields.on_call"] {
        assert_eq!(
            compile_email_body_template(&format!("<b>{{{{{name}}}}}</b>"), &vars, &HashSet::new()),
            "<b>Sam &amp; Kim</b>"
        );
    }
}

#[test]
fn allowed_domain_matching_supports_exact_and_subdomains() {
    let allowed = parse_allowed_domains(Some("@acme.com, example.org"));
    assert!(email_matches_allowed_domains("ops@acme.com", &allowed));
    assert!(email_matches_allowed_domains("ops@eu.acme.com", &allowed));
    assert!(!email_matches_allowed_domains("ops@evilacme.com", &allowed));
    assert!(email_matches_allowed_domains("user@example.org", &allowed));
}

#[test]
fn reminder_and_report_schedule_advancement() -> Result<(), Box<dyn std::error::Error>> {
    let now = Utc
        .with_ymd_and_hms(2026, 6, 10, 12, 0, 0)
        .single()
        .ok_or("invalid now")?;
    let starts = Utc
        .with_ymd_and_hms(2026, 6, 12, 12, 0, 0)
        .single()
        .ok_or("invalid starts")?;
    let reminders = json!([
        { "intervalType": "Day", "intervalCount": { "value": 3 } }, // 2026-06-09 (past)
        { "intervalType": "Day", "intervalCount": { "value": 1 } }, // 2026-06-11 (future)
        { "intervalType": "Hour", "intervalCount": { "value": 1 } } // 2026-06-12 11:00 (future)
    ]);
    let next = compute_next_reminder_time(starts, Some(&reminders), now);
    assert_eq!(next, Utc.with_ymd_and_hms(2026, 6, 11, 12, 0, 0).single());

    let report_due = Utc
        .with_ymd_and_hms(2026, 1, 31, 9, 0, 0)
        .single()
        .ok_or("invalid report_due")?;
    let monthly = json!({ "intervalType": "Month", "intervalCount": { "value": 1 } });
    let next_rep = compute_next_report_date(report_due, Some(&monthly), Some("UTC"), report_due);
    assert_eq!(
        Some(next_rep),
        Utc.with_ymd_and_hms(2026, 2, 28, 9, 0, 0).single()
    );
    Ok(())
}

#[derive(Debug, Default)]
struct RecordingMailTransport {
    sent: Arc<TokioMutex<Vec<(String, String)>>>,
}

#[async_trait::async_trait]
impl ou_notifications::email::MailTransport for RecordingMailTransport {
    fn provider_name(&self) -> &'static str {
        "recording-test"
    }

    async fn send_mail(
        &self,
        msg: &ou_notifications::email::EmailMessage,
    ) -> Result<Option<String>, ou_notifications::email::EmailError> {
        self.sent
            .lock()
            .await
            .push((msg.to.clone(), msg.subject.clone()));
        Ok(Some("mock-msg-id".to_string()))
    }
}

#[derive(Debug)]
struct RecordingMailTransports {
    sent: Arc<TokioMutex<Vec<(String, String)>>>,
}

#[async_trait::async_trait]
impl ou_notifications::email_service::MailTransports for RecordingMailTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<
        Box<dyn ou_notifications::email::MailTransport>,
        ou_notifications::email_service::EmailSendError,
    > {
        Ok(Box::new(RecordingMailTransport {
            sent: Arc::clone(&self.sent),
        }))
    }

    fn server_sendgrid(
        &self,
        _config: &ou_notifications::email_settings::SendGridConfig,
    ) -> Box<dyn ou_notifications::email::MailTransport> {
        Box::new(RecordingMailTransport {
            sent: Arc::clone(&self.sent),
        })
    }
}

type SentEmailLog = Arc<TokioMutex<Vec<(String, String)>>>;

fn recording_mail_service(
    pool: &PgPool,
) -> (
    Arc<ou_db_pg::PgService>,
    Arc<ou_notifications::email_service::MailService>,
    SentEmailLog,
) {
    let sent = Arc::new(TokioMutex::new(Vec::new()));
    let pg_service = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig::default(),
    ));
    let mail = Arc::new(ou_notifications::email_service::MailService::new(
        Arc::new(ou_notifications::email_store::PgEmailStore::new(
            Arc::clone(&pg_service),
        )),
        Arc::new(RecordingMailTransports {
            sent: Arc::clone(&sent),
        }),
        ou_notifications::email_settings::ServerEmailEnvironmentReading {
            is_set: true,
            server_type: Some(ou_notifications::email_settings::EmailServerType::Sendgrid),
            settings: Some(ou_notifications::email_settings::ServerEmailSettings {
                email_server_type: Some("Sendgrid".to_string()),
                sendgrid_api_key: Some("SG.test-key".to_string()),
                sendgrid_from_email: Some("alerts@oneuptime.test".to_string()),
                sendgrid_from_name: Some("OneUptime Test".to_string()),
                ..ou_notifications::email_settings::ServerEmailSettings::default()
            }),
            problems: Vec::new(),
            ignored: Vec::new(),
        },
        ou_notifications::email_templates::EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    ));
    (pg_service, mail, sent)
}

#[tokio::test]
async fn live_pg_incident_notifications_coordination_reminders_reports_and_rollups(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (pg_service, mail_service, sent_emails) = recording_mail_service(&pool);
    let cache: Arc<dyn ou_cache::CacheBackend> = Arc::new(ou_cache::LocalCacheBackend::new(128));
    let deps = ExecutorDeps::new(pool.clone(), pg_service, cache).with_mail_service(mail_service);
    let now = Utc::now();

    // Seed Project, User, TeamMember, UserEmail
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Acme Status', $2)"#,
    )
    .bind(project_id)
    .bind(format!("acme-status-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
           VALUES ($1, 1, 'owner@acme.test', 'Acme Owner', $2)"#,
    )
    .bind(user_id)
    .bind(format!("owner-{}", user_id.simple()))
    .execute(&pool)
    .await?;

    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Ops', $3)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("ops-{}", team_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "TeamMember"
           ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "UserEmail"
           ("_id", "version", "projectId", "userId", "email", "isVerified", "verificationCode")
           VALUES ($1, 1, $2, $3, 'owner@acme.test', TRUE, '123456')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    // Monitor + statuses + StatusPage + Resource
    let mon_ok = Uuid::new_v4();
    let mon_down = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus"
           ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority")
           VALUES ($1, 1, $3, 'Operational', 'op', '#00ff00', TRUE, 1),
                  ($2, 1, $3, 'Offline', 'off', '#ff0000', FALSE, 2)"#,
    )
    .bind(mon_ok)
    .bind(mon_down)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let monitor_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor"
           ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES ($1, 1, $2, 'API Gateway', $3, 'Website', $4)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("api-gw-{}", monitor_id.simple()))
    .bind(mon_ok)
    .execute(&pool)
    .await?;

    let status_page_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage"
           ("_id", "version", "projectId", "name", "slug", "isPublicStatusPage",
            "enableEmailSubscribers", "enableSmsSubscribers", "enableWebhookSubscribers",
            "allowSubscribersToChooseResources", "allowSubscribersToChooseEventTypes",
            "allowedSubscriberEmailDomains",
            "isReportEnabled", "sendNextReportBy", "reportDataInDays", "reportRecurringInterval")
           VALUES ($1, 1, $2, 'Acme Cloud', $3, TRUE,
                   TRUE, FALSE, FALSE,
                   TRUE, TRUE,
                   'acme.test',
                   TRUE, $4, 7, '{"intervalType":"Day","intervalCount":{"value":7}}'::jsonb)"#,
    )
    .bind(status_page_id)
    .bind(project_id)
    .bind(format!("acme-cloud-{}", status_page_id.simple()))
    .bind(now - ChronoDuration::minutes(5))
    .execute(&pool)
    .await?;

    let sp_res_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageResource"
           ("_id", "version", "projectId", "statusPageId", "monitorId", "displayName", "order")
           VALUES ($1, 1, $2, $3, $4, 'API Gateway', 1)"#,
    )
    .bind(sp_res_id)
    .bind(project_id)
    .bind(status_page_id)
    .bind(monitor_id)
    .execute(&pool)
    .await?;

    // Subscribers:
    // 1. confirmed, matching domain & subscribed to all resources + Incident event -> DELIVER
    // 2. confirmed, wrong domain -> FILTERED OUT
    // 3. unconfirmed -> FILTERED OUT
    let sub_good = Uuid::new_v4();
    let sub_bad_domain = Uuid::new_v4();
    let sub_unconfirmed = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageSubscriber"
           ("_id", "version", "projectId", "statusPageId", "subscriberEmail",
            "isSubscriptionConfirmed", "isUnsubscribed",
            "isSubscribedToAllResources", "isSubscribedToAllEventTypes",
            "statusPageEventTypes")
           VALUES
             ($1, 1, $4, $5, 'alice@acme.test', TRUE, FALSE, TRUE, FALSE, '["Incident"]'::jsonb),
             ($2, 1, $4, $5, 'bob@other.test', TRUE, FALSE, TRUE, TRUE, '[]'::jsonb),
             ($3, 1, $4, $5, 'carol@acme.test', FALSE, FALSE, TRUE, TRUE, '[]'::jsonb)"#,
    )
    .bind(sub_good)
    .bind(sub_bad_domain)
    .bind(sub_unconfirmed)
    .bind(project_id)
    .bind(status_page_id)
    .execute(&pool)
    .await?;

    // Incident + IncidentPublicNote
    let inc_state = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState"
           ("_id", "version", "projectId", "name", "slug", "color", "isCreatedState", "order")
           VALUES ($1, 1, $2, 'Investigating', 'inv', '#ff0000', TRUE, 1)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity"
           ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', 'crit', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let incident_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident"
           ("_id", "version", "projectId", "title", "description", "slug",
            "currentIncidentStateId", "incidentSeverityId",
            "isVisibleOnStatusPage",
            "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated",
            "subscriberNotificationStatusOnIncidentCreated")
           VALUES ($1, 1, $2, 'API Latency Spike', '**Investigating** elevated latency', $3,
                   $4, $5, TRUE, TRUE, 'Pending')"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(format!("inc-{}", incident_id.simple()))
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;

    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(incident_id)
        .bind(monitor_id)
        .execute(&pool)
        .await?;

    // Public note with both NoteCreated and NoteUpdated Pending -> Update-vs-Create coordination skips NoteUpdated!
    let note_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentPublicNote"
           ("_id", "version", "projectId", "incidentId", "note", "isPublished",
            "shouldStatusPageSubscribersBeNotifiedOnNoteCreated",
            "subscriberNotificationStatusOnNoteCreated",
            "subscriberNotificationStatusOnNoteUpdated")
           VALUES ($1, 1, $2, $3, 'Initial update', TRUE, TRUE, 'Pending', 'Pending')"#,
    )
    .bind(note_id)
    .bind(project_id)
    .bind(incident_id)
    .execute(&pool)
    .await?;

    let note_update_before_create = run_subscriber_notification_job(
        &deps,
        &JobDeadline::none(),
        SubscriberNotificationJobKind::IncidentNoteUpdated,
    )
    .await?;
    assert_eq!(note_update_before_create, 1);
    let note_update_status: String = sqlx::query_scalar(
        r#"SELECT "subscriberNotificationStatusOnNoteUpdated" FROM "IncidentPublicNote" WHERE "_id" = $1"#,
    )
    .bind(note_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(note_update_status, "Skipped");

    // Now run Incident:SendNotificationToSubscribers -> emails ONLY alice@acme.test, checkpoints page, writes IncidentFeed, mints unsubscribeToken
    let inc_processed = run_subscriber_notification_job(
        &deps,
        &JobDeadline::none(),
        SubscriberNotificationJobKind::IncidentCreated,
    )
    .await?;
    assert_eq!(inc_processed, 1);

    let inc_row = sqlx::query(
        r#"SELECT "subscriberNotificationStatusOnIncidentCreated" AS st,
                  "statusPagesNotifiedOnCreation" AS pages
           FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(inc_row.try_get::<String, _>("st")?, "Success");
    let notified_pages: Option<Value> = inc_row.try_get("pages")?;
    assert_eq!(
        notified_pages,
        Some(json!([status_page_id.to_string().to_ascii_lowercase()]))
    );

    let stored_token: Option<String> = sqlx::query_scalar(
        r#"SELECT "unsubscribeToken" FROM "StatusPageSubscriber" WHERE "_id" = $1"#,
    )
    .bind(sub_good)
    .fetch_one(&pool)
    .await?;
    // The minted token is kept encrypted at rest, as Node kept it: with Node's own key on a
    // server that set no ENCRYPTION_SECRET, as this one.
    let stored_token = stored_token.unwrap_or_default();
    assert!(
        stored_token.starts_with(ENCRYPTED_VALUE_PREFIX),
        "{stored_token}"
    );
    let token = decrypt_with_rotation(&stored_token, ou_config::DEFAULT_ENCRYPTION_SECRET, None)?;
    assert!(is_valid_hex64(&token), "{token}");

    let feed_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentFeed"
           WHERE "incidentId" = $1 AND "incidentFeedEventType" = 'SubscriberNotificationSent'"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(feed_count, 1);

    {
        let emails = sent_emails.lock().await;
        assert_eq!(emails.len(), 1, "only alice@acme.test should be emailed");
        assert_eq!(emails[0].0, "alice@acme.test");
        assert!(emails[0].1.contains("API Latency Spike"), "{}", emails[0].1);
    }

    // Test Job #11: ScheduledMaintenance reminder advancement + delivery
    let sm_state = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState"
           ("_id", "version", "projectId", "name", "slug", "color", "isScheduledState", "order")
           VALUES ($1, 1, $2, 'Scheduled', 'sched', '#3b82f6', TRUE, 1)"#,
    )
    .bind(sm_state)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let sm_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance"
           ("_id", "version", "projectId", "title", "description", "slug",
            "currentScheduledMaintenanceStateId", "startsAt", "endsAt",
            "isVisibleOnStatusPage",
            "nextSubscriberNotificationBeforeTheEventAt",
            "sendSubscriberNotificationsOnBeforeTheEvent")
           VALUES ($1, 1, $2, 'DB Upgrade', 'Routine upgrade', $3,
                   $4, $5, $6, TRUE, $7,
                   '[{"intervalType":"Hour","intervalCount":{"value":1}}]'::jsonb)"#,
    )
    .bind(sm_id)
    .bind(project_id)
    .bind(format!("sm-{}", sm_id.simple()))
    .bind(sm_state)
    .bind(now + ChronoDuration::hours(4))
    .bind(now + ChronoDuration::hours(5))
    .bind(now - ChronoDuration::minutes(1))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceStatusPage"
           ("scheduledMaintenanceId", "statusPageId") VALUES ($1, $2)"#,
    )
    .bind(sm_id)
    .bind(status_page_id)
    .execute(&pool)
    .await?;

    // Subscribe alice to all event types so maintenance reminder & reports also reach her
    sqlx::query(
        r#"UPDATE "StatusPageSubscriber"
           SET "isSubscribedToAllEventTypes" = TRUE WHERE "_id" = $1"#,
    )
    .bind(sub_good)
    .execute(&pool)
    .await?;

    let rem_count =
        send_scheduled_maintenance_subscriber_reminders(&deps, &JobDeadline::none()).await?;
    assert_eq!(rem_count, 1);
    let next_rem: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "nextSubscriberNotificationBeforeTheEventAt" FROM "ScheduledMaintenance" WHERE "_id" = $1"#,
    )
    .bind(sm_id)
    .fetch_one(&pool)
    .await?;
    assert!(next_rem.is_some_and(|t| t > now));

    // Test Job #17: StatusPage:SendReportToSubscribers
    sqlx::query(
        r#"INSERT INTO "MonitorStatusTimeline"
           ("_id", "version", "projectId", "monitorId", "monitorStatusId", "startsAt", "endsAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(monitor_id)
    .bind(mon_down)
    .bind(now - ChronoDuration::days(2))
    .bind(now - ChronoDuration::days(2) + ChronoDuration::minutes(30))
    .execute(&pool)
    .await?;

    let reports_sent = send_status_page_reports(&deps, &JobDeadline::none()).await?;
    assert_eq!(reports_sent, 1);
    let next_rep: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "sendNextReportBy" FROM "StatusPage" WHERE "_id" = $1"#)
            .bind(status_page_id)
            .fetch_one(&pool)
            .await?;
    assert!(next_rep.is_some_and(|t| t > now));

    // Test Job #19: EmailRollup:FlushDueRollups
    for idx in 0..2 {
        sqlx::query(
            r#"INSERT INTO "UserNotificationEmailRollupItem"
               ("_id", "version", "projectId", "userId", "toEmail",
                "eventType", "rollupCategory", "subject", "viewLink", "createdAt")
               VALUES ($1, 1, $2, $3, 'owner@acme.test',
                       'Incident Created', 'Incident', $4, 'https://oneuptime.test/inc', $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(user_id)
        .bind(format!("Burst Incident #{idx}"))
        .bind(now - ChronoDuration::minutes(10))
        .execute(&pool)
        .await?;
    }

    let rollups = flush_due_email_rollups(&deps, &JobDeadline::none()).await?;
    assert_eq!(rollups, 1);
    let batch_row = sqlx::query(
        r#"SELECT "status", "itemCount" FROM "UserNotificationEmailRollupBatch"
           WHERE "projectId" = $1 AND "userId" = $2"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(batch_row.try_get::<String, _>("status")?, "Sent");
    assert_eq!(batch_row.try_get::<i32, _>("itemCount")?, 2);

    // Confirm all 4 emails were actually logged in EmailLog via MailService
    let email_log_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "EmailLog" WHERE "projectId" = $1 AND "status" = 'Success'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        email_log_count, 4,
        "incident + reminder + report + rollup emails should all succeed and log in EmailLog"
    );
    Ok(())
}

#[test]
fn status_page_subscriber_report_template_renders_full_sections(
) -> Result<(), Box<dyn std::error::Error>> {
    let page = LoadedStatusPage {
        id: Uuid::new_v4(),
        project_id: Uuid::new_v4(),
        name: "Acme Status".to_string(),
        is_public: true,
        url: "https://status.acme.test".to_string(),
        logo_url: String::new(),
        footer_text: "Thank you for subscribing.".to_string(),
        default_language: "en".to_string(),
        smtp_config_id: None,
        call_sms_config_id: None,
        send_subscriber_notifications: true,
        allow_choose_resources: true,
        allow_choose_event_types: true,
        limit_to_private_users: false,
        allowed_email_domains: Vec::new(),
        subscriber_timezones: vec!["UTC".to_string()],
        only_show_scoped_incidents: false,
    };
    let row = json!({
        "isGroup": false,
        "name": "Payments API",
        "depth": 0,
        "indentInPixels": 0,
        "uptimePercentAsString": "99.92%",
        "downtimeInHoursAndMinutes": "0h 15m",
        "totalIncidentCount": 2,
    });
    let period_texts = StatusPageReportPeriodTexts {
        period_name: "the last 7 days".to_string(),
        report_dates: "7 days (Apr 1, 2026 - Apr 8, 2026)".to_string(),
        start_date: "Apr 1, 2026".to_string(),
        end_date: "Apr 8, 2026".to_string(),
    };
    let vars = build_status_page_report_template_vars(StatusPageReportTemplateInput {
        page: &page,
        period: &period_texts,
        report_timezone: "UTC",
        average_uptime_percent: "99.92%",
        total_downtime_in_hours_and_minutes: "0h 15m",
        total_incidents: 2,
        has_resources: true,
        has_uptime: true,
        report_resources: vec![row.clone()],
        report_rows: vec![row],
    });
    let html = render_email_template("StatusPageSubscriberReport.hbs", &Value::Object(vars))?;
    assert!(html.contains("Uptime Report: Acme Status"));
    assert!(html.contains("99.92%"));
    assert!(html.contains("0h 15m"));
    assert!(html.contains("Payments API"));
    assert!(html.contains("Per-resource breakdown"));
    assert!(html.contains("Apr 1, 2026"));
    Ok(())
}

#[test]
fn notification_rollup_template_renders_sections_links_and_escaped_html(
) -> Result<(), Box<dyn std::error::Error>> {
    let project_id = Uuid::new_v4();
    let items = vec![
        (
            "Send alert created notification when I am the owner of the alert".to_string(),
            "High CPU on node-1".to_string(),
            None,
        ),
        (
            "Send incident created notification when I am the owner of the incident".to_string(),
            "DB Latency Spike".to_string(),
            Some("https://oneuptime.test/dashboard/inc/1".to_string()),
        ),
    ];
    let vars = build_email_rollup_template_vars(
        project_id,
        "Acme <Prod>",
        "https://oneuptime.test",
        5,
        &items,
    );
    let html = render_email_template("NotificationRollup.hbs", &Value::Object(vars))?;
    assert!(html.contains("5 notifications in Acme &lt;Prod&gt;"));
    assert!(html.contains("<strong>Acme &lt;Prod&gt;</strong>"));
    // Node's headings, the counts by heading when they tie, and the
    // sections in Node's order: incidents before alerts.
    assert!(html.contains("1 Alerts \u{00b7} 1 Incidents"), "{html}");
    let incidents = html.find(">Incidents<").ok_or("no Incidents section")?;
    let alerts = html.find(">Alerts<").ok_or("no Alerts section")?;
    assert!(incidents < alerts);
    assert!(html.contains("DB Latency Spike"));
    assert!(html.contains("https://oneuptime.test/dashboard/inc/1"));
    assert!(html.contains("High CPU on node-1"));
    assert!(html.contains("And <strong>3</strong> more notifications"));
    assert!(html.contains(&format!(
        "https://oneuptime.test/dashboard/{project_id}/user-settings/notification-settings"
    )));
    Ok(())
}

#[test]
fn decrypt_subscriber_secret_handles_encrypted_rotated_and_plaintext_values() {
    let current = "current-secret-key";
    let previous = "previous-secret-key";
    let webhook = "https://hooks.example.com/status-page";
    let slack = "https://hooks.slack.com/services/T000/B000/XXXX";
    let token = "a".repeat(64);

    let enc_webhook = encrypt(webhook, current);
    let enc_slack_prev = encrypt(slack, previous);
    let enc_token = encrypt(&token, current);

    assert_eq!(
        decrypt_subscriber_secret(Some(enc_webhook), current, Some(previous), is_plaintext_url),
        Some(webhook.to_string())
    );
    assert_eq!(
        decrypt_subscriber_secret(
            Some(enc_slack_prev),
            current,
            Some(previous),
            is_plaintext_url
        ),
        Some(slack.to_string())
    );
    assert_eq!(
        decrypt_subscriber_secret(Some(enc_token), current, Some(previous), is_valid_hex64),
        Some(token.clone())
    );
    assert_eq!(
        decrypt_subscriber_secret(
            Some(webhook.to_string()),
            current,
            Some(previous),
            is_plaintext_url
        ),
        Some(webhook.to_string())
    );
    assert_eq!(
        decrypt_subscriber_secret(Some(token.clone()), current, Some(previous), is_valid_hex64),
        Some(token)
    );
    assert_eq!(
        decrypt_subscriber_secret(
            Some(format!("{ENCRYPTED_VALUE_PREFIX}corrupted")),
            current,
            None,
            is_plaintext_url
        ),
        None
    );
}

#[test]
fn all_15_subscriber_hbs_templates_render_with_complete_content_and_colors(
) -> Result<(), Box<dyn std::error::Error>> {
    let page = LoadedStatusPage {
        id: Uuid::new_v4(),
        project_id: Uuid::new_v4(),
        name: "Acme Status".to_string(),
        is_public: true,
        url: "https://status.acme.test".to_string(),
        logo_url: String::new(),
        footer_text: "Acme footer.".to_string(),
        default_language: "en".to_string(),
        smtp_config_id: None,
        call_sms_config_id: None,
        send_subscriber_notifications: true,
        allow_choose_resources: false,
        allow_choose_event_types: false,
        limit_to_private_users: false,
        allowed_email_domains: Vec::new(),
        subscriber_timezones: vec!["America/New_York".to_string(), "UTC".to_string()],
        only_show_scoped_incidents: false,
    };
    let dt = Utc
        .with_ymd_and_hms(2026, 12, 20, 2, 0, 0)
        .single()
        .ok_or("invalid dt")?;
    let en = ServerTranslator::for_reader(Some("en"));
    let resources = vec!["API Gateway".to_string(), "Checkout".to_string()];

    let cf_payload = IncidentCustomFields(vec![IncidentCustomField {
        name: "Customer Impact".to_string(),
        variable_key: Some("region".to_string()),
        field_type: Some("Text".to_string()),
        is_included: true,
        value: Some(json!("EU region only")),
    }]);

    let cases: Vec<(
        SubscriberNotificationJobKind,
        EventNotificationPayload,
        &[&str],
    )> = vec![
        (
            SubscriberNotificationJobKind::IncidentCreated,
            EventNotificationPayload {
                project_id: page.project_id,
                title: "Database Failover".to_string(),
                description_markdown: "**Primary** node failed over".to_string(),
                summary_markdown: "**Primary** node failed over".to_string(),
                details_path: "/incidents/1".to_string(),
                incident_number: "42".to_string(),
                severity_name: Some("Critical".to_string()),
                severity_color: Some("#ef4444".to_string()),
                state_name: Some("Investigating".to_string()),
                state_color: Some("#f59e0b".to_string()),
                note_markdown: None,
                postmortem_markdown: None,
                posted_at: None,
                starts_at: None,
                ends_at: None,
                incident_labels: vec!["prod".to_string(), "tier-1".to_string()],
                incident_custom_fields: cf_payload.clone(),
                monitor_ids: Vec::new(),
                incident_reaches: None,
                explicit_page_ids: None,
                already_notified_pages: HashSet::new(),
                incident_id: Some(Uuid::new_v4()),
                episode_id: None,
                scheduled_maintenance_id: None,
                announcement_id: None,
            },
            &[
                "Database Failover",
                "Critical",
                "#ef4444",
                "EU region only",
                "Primary",
            ],
        ),
        (
            SubscriberNotificationJobKind::IncidentPostmortemPublished,
            EventNotificationPayload {
                project_id: page.project_id,
                title: "Database Failover".to_string(),
                description_markdown: "Desc".to_string(),
                summary_markdown: "Root cause was disk saturation".to_string(),
                details_path: "/incidents/1".to_string(),
                incident_number: "42".to_string(),
                severity_name: Some("Critical".to_string()),
                severity_color: Some("#ef4444".to_string()),
                state_name: Some("Resolved".to_string()),
                state_color: Some("#10b981".to_string()),
                note_markdown: None,
                postmortem_markdown: Some("Root cause was **disk saturation**.".to_string()),
                posted_at: None,
                starts_at: None,
                ends_at: None,
                incident_labels: vec!["prod".to_string()],
                incident_custom_fields: cf_payload.clone(),
                monitor_ids: Vec::new(),
                incident_reaches: None,
                explicit_page_ids: None,
                already_notified_pages: HashSet::new(),
                incident_id: Some(Uuid::new_v4()),
                episode_id: None,
                scheduled_maintenance_id: None,
                announcement_id: None,
            },
            &["Database Failover", "disk saturation", "EU region only"],
        ),
        (
            SubscriberNotificationJobKind::IncidentNoteCreated,
            EventNotificationPayload {
                project_id: page.project_id,
                title: "Database Failover".to_string(),
                description_markdown: "Desc".to_string(),
                summary_markdown: "Mitigation deployed".to_string(),
                details_path: "/incidents/1".to_string(),
                incident_number: "42".to_string(),
                severity_name: Some("Critical".to_string()),
                severity_color: Some("#ef4444".to_string()),
                state_name: Some("Identified".to_string()),
                state_color: Some("#3b82f6".to_string()),
                note_markdown: Some("Mitigation deployed in **eu-west-1**.".to_string()),
                postmortem_markdown: None,
                posted_at: Some(dt),
                starts_at: None,
                ends_at: None,
                incident_labels: vec!["prod".to_string()],
                incident_custom_fields: cf_payload.clone(),
                monitor_ids: Vec::new(),
                incident_reaches: None,
                explicit_page_ids: None,
                already_notified_pages: HashSet::new(),
                incident_id: Some(Uuid::new_v4()),
                episode_id: None,
                scheduled_maintenance_id: None,
                announcement_id: None,
            },
            &[
                "Database Failover",
                "Mitigation deployed",
                "Identified",
                "EU region only",
            ],
        ),
        (
            SubscriberNotificationJobKind::IncidentNoteUpdated,
            EventNotificationPayload {
                project_id: page.project_id,
                title: "Database Failover".to_string(),
                description_markdown: "Desc".to_string(),
                summary_markdown: "Revised mitigation note".to_string(),
                details_path: "/incidents/1".to_string(),
                incident_number: "42".to_string(),
                severity_name: Some("Critical".to_string()),
                severity_color: Some("#ef4444".to_string()),
                state_name: Some("Identified".to_string()),
                state_color: Some("#3b82f6".to_string()),
                note_markdown: Some("Revised mitigation note text".to_string()),
                postmortem_markdown: None,
                posted_at: Some(dt),
                starts_at: None,
                ends_at: None,
                incident_labels: Vec::new(),
                incident_custom_fields: cf_payload.clone(),
                monitor_ids: Vec::new(),
                incident_reaches: None,
                explicit_page_ids: None,
                already_notified_pages: HashSet::new(),
                incident_id: Some(Uuid::new_v4()),
                episode_id: None,
                scheduled_maintenance_id: None,
                announcement_id: None,
            },
            &["Revised mitigation note text", "EU region only"],
        ),
        (
            SubscriberNotificationJobKind::IncidentStateChanged,
            EventNotificationPayload {
                project_id: page.project_id,
                title: "Database Failover".to_string(),
                description_markdown: "Desc".to_string(),
                summary_markdown: "Desc".to_string(),
                details_path: "/incidents/1".to_string(),
                incident_number: "42".to_string(),
                severity_name: Some("Critical".to_string()),
                severity_color: Some("#ef4444".to_string()),
                state_name: Some("Resolved".to_string()),
                state_color: Some("#10b981".to_string()),
                note_markdown: None,
                postmortem_markdown: None,
                posted_at: None,
                starts_at: None,
                ends_at: None,
                incident_labels: Vec::new(),
                incident_custom_fields: cf_payload.clone(),
                monitor_ids: Vec::new(),
                incident_reaches: None,
                explicit_page_ids: None,
                already_notified_pages: HashSet::new(),
                incident_id: Some(Uuid::new_v4()),
                episode_id: None,
                scheduled_maintenance_id: None,
                announcement_id: None,
            },
            &[
                "Incident on API Gateway, Checkout is Resolved",
                "#10b981",
                "EU region only",
            ],
        ),
        (
            SubscriberNotificationJobKind::EpisodeCreated,
            EventNotificationPayload {
                project_id: page.project_id,
                title: "Regional Latency".to_string(),
                description_markdown: "Multiple APIs slow".to_string(),
                summary_markdown: "Multiple APIs slow".to_string(),
                details_path: "/incidents/2".to_string(),
                incident_number: String::new(),
                severity_name: Some("Major".to_string()),
                severity_color: Some("#f97316".to_string()),
                state_name: Some("Investigating".to_string()),
                state_color: Some("#f59e0b".to_string()),
                note_markdown: None,
                postmortem_markdown: None,
                posted_at: None,
                starts_at: None,
                ends_at: None,
                incident_labels: Vec::new(),
                incident_custom_fields: IncidentCustomFields::default(),
                monitor_ids: Vec::new(),
                incident_reaches: None,
                explicit_page_ids: None,
                already_notified_pages: HashSet::new(),
                incident_id: None,
                episode_id: Some(Uuid::new_v4()),
                scheduled_maintenance_id: None,
                announcement_id: None,
            },
            &["Regional Latency", "Major", "#f97316", "Multiple APIs slow"],
        ),
        (
            SubscriberNotificationJobKind::EpisodeNoteCreated,
            EventNotificationPayload {
                project_id: page.project_id,
                title: "Regional Latency".to_string(),
                description_markdown: "Desc".to_string(),
                summary_markdown: "Episode note body".to_string(),
                details_path: "/incidents/2".to_string(),
                incident_number: String::new(),
                severity_name: Some("Major".to_string()),
                severity_color: Some("#f97316".to_string()),
                state_name: None,
                state_color: None,
                note_markdown: Some("Episode note body here".to_string()),
                postmortem_markdown: None,
                posted_at: Some(dt),
                starts_at: None,
                ends_at: None,
                incident_labels: Vec::new(),
                incident_custom_fields: IncidentCustomFields::default(),
                monitor_ids: Vec::new(),
                incident_reaches: None,
                explicit_page_ids: None,
                already_notified_pages: HashSet::new(),
                incident_id: None,
                episode_id: Some(Uuid::new_v4()),
                scheduled_maintenance_id: None,
                announcement_id: None,
            },
            &["Regional Latency", "Episode note body here"],
        ),
        (
            SubscriberNotificationJobKind::EpisodeNoteUpdated,
            EventNotificationPayload {
                project_id: page.project_id,
                title: "Regional Latency".to_string(),
                description_markdown: "Desc".to_string(),
                summary_markdown: "Episode note updated".to_string(),
                details_path: "/incidents/2".to_string(),
                incident_number: String::new(),
                severity_name: Some("Major".to_string()),
                severity_color: Some("#f97316".to_string()),
                state_name: None,
                state_color: None,
                note_markdown: Some("Episode updated note body".to_string()),
                postmortem_markdown: None,
                posted_at: Some(dt),
                starts_at: None,
                ends_at: None,
                incident_labels: Vec::new(),
                incident_custom_fields: IncidentCustomFields::default(),
                monitor_ids: Vec::new(),
                incident_reaches: None,
                explicit_page_ids: None,
                already_notified_pages: HashSet::new(),
                incident_id: None,
                episode_id: Some(Uuid::new_v4()),
                scheduled_maintenance_id: None,
                announcement_id: None,
            },
            &["Regional Latency", "Episode updated note body"],
        ),
        (
            SubscriberNotificationJobKind::EpisodeStateChanged,
            EventNotificationPayload {
                project_id: page.project_id,
                title: "Regional Latency".to_string(),
                description_markdown: "Desc".to_string(),
                summary_markdown: "Desc".to_string(),
                details_path: "/incidents/2".to_string(),
                incident_number: String::new(),
                severity_name: Some("Major".to_string()),
                severity_color: Some("#f97316".to_string()),
                state_name: Some("Resolved".to_string()),
                state_color: Some("#10b981".to_string()),
                note_markdown: None,
                postmortem_markdown: None,
                posted_at: None,
                starts_at: None,
                ends_at: None,
                incident_labels: Vec::new(),
                incident_custom_fields: IncidentCustomFields::default(),
                monitor_ids: Vec::new(),
                incident_reaches: None,
                explicit_page_ids: None,
                already_notified_pages: HashSet::new(),
                incident_id: None,
                episode_id: Some(Uuid::new_v4()),
                scheduled_maintenance_id: None,
                announcement_id: None,
            },
            &["Incident on API Gateway, Checkout is Resolved", "#10b981"],
        ),
        (
            SubscriberNotificationJobKind::ScheduledMaintenanceCreated,
            EventNotificationPayload {
                project_id: page.project_id,
                title: "Cluster Upgrade".to_string(),
                description_markdown: "Planned upgrade".to_string(),
                summary_markdown: "Planned upgrade".to_string(),
                details_path: "/scheduled-events/3".to_string(),
                incident_number: String::new(),
                severity_name: None,
                severity_color: None,
                state_name: Some("Scheduled".to_string()),
                state_color: Some("#3b82f6".to_string()),
                note_markdown: None,
                postmortem_markdown: None,
                posted_at: None,
                starts_at: Some(dt),
                ends_at: Some(dt + ChronoDuration::hours(2)),
                incident_labels: Vec::new(),
                incident_custom_fields: IncidentCustomFields::default(),
                monitor_ids: Vec::new(),
                incident_reaches: None,
                explicit_page_ids: None,
                already_notified_pages: HashSet::new(),
                incident_id: None,
                episode_id: None,
                scheduled_maintenance_id: Some(Uuid::new_v4()),
                announcement_id: None,
            },
            &["Cluster Upgrade", "EST", "UTC", "Planned upgrade"],
        ),
        (
            SubscriberNotificationJobKind::ScheduledMaintenanceNoteCreated,
            EventNotificationPayload {
                project_id: page.project_id,
                title: "Cluster Upgrade".to_string(),
                description_markdown: "Planned upgrade".to_string(),
                summary_markdown: "Maintenance note".to_string(),
                details_path: "/scheduled-events/3".to_string(),
                incident_number: String::new(),
                severity_name: None,
                severity_color: None,
                state_name: Some("Ongoing".to_string()),
                state_color: Some("#f59e0b".to_string()),
                note_markdown: Some("Upgrade is 50% complete".to_string()),
                postmortem_markdown: None,
                posted_at: Some(dt),
                starts_at: Some(dt),
                ends_at: None,
                incident_labels: Vec::new(),
                incident_custom_fields: IncidentCustomFields::default(),
                monitor_ids: Vec::new(),
                incident_reaches: None,
                explicit_page_ids: None,
                already_notified_pages: HashSet::new(),
                incident_id: None,
                episode_id: None,
                scheduled_maintenance_id: Some(Uuid::new_v4()),
                announcement_id: None,
            },
            &["Cluster Upgrade", "Upgrade is 50% complete", "Ongoing"],
        ),
        (
            SubscriberNotificationJobKind::ScheduledMaintenanceNoteUpdated,
            EventNotificationPayload {
                project_id: page.project_id,
                title: "Cluster Upgrade".to_string(),
                description_markdown: "Planned upgrade".to_string(),
                summary_markdown: "Updated maintenance note".to_string(),
                details_path: "/scheduled-events/3".to_string(),
                incident_number: String::new(),
                severity_name: None,
                severity_color: None,
                state_name: Some("Ongoing".to_string()),
                state_color: Some("#f59e0b".to_string()),
                note_markdown: Some("Upgrade is 90% complete".to_string()),
                postmortem_markdown: None,
                posted_at: Some(dt),
                starts_at: Some(dt),
                ends_at: None,
                incident_labels: Vec::new(),
                incident_custom_fields: IncidentCustomFields::default(),
                monitor_ids: Vec::new(),
                incident_reaches: None,
                explicit_page_ids: None,
                already_notified_pages: HashSet::new(),
                incident_id: None,
                episode_id: None,
                scheduled_maintenance_id: Some(Uuid::new_v4()),
                announcement_id: None,
            },
            &["Cluster Upgrade", "Upgrade is 90% complete"],
        ),
        (
            SubscriberNotificationJobKind::ScheduledMaintenanceStateChanged,
            EventNotificationPayload {
                project_id: page.project_id,
                title: "Cluster Upgrade".to_string(),
                description_markdown: "Planned upgrade".to_string(),
                summary_markdown: "Planned upgrade".to_string(),
                details_path: "/scheduled-events/3".to_string(),
                incident_number: String::new(),
                severity_name: None,
                severity_color: None,
                state_name: Some("Completed".to_string()),
                state_color: Some("#10b981".to_string()),
                note_markdown: None,
                postmortem_markdown: None,
                posted_at: None,
                starts_at: Some(dt),
                ends_at: None,
                incident_labels: Vec::new(),
                incident_custom_fields: IncidentCustomFields::default(),
                monitor_ids: Vec::new(),
                incident_reaches: None,
                explicit_page_ids: None,
                already_notified_pages: HashSet::new(),
                incident_id: None,
                episode_id: None,
                scheduled_maintenance_id: Some(Uuid::new_v4()),
                announcement_id: None,
            },
            &["Cluster Upgrade", "Completed", "#10b981"],
        ),
        (
            SubscriberNotificationJobKind::AnnouncementCreated,
            EventNotificationPayload {
                project_id: page.project_id,
                title: "New EU Region".to_string(),
                description_markdown: "EU region is now live!".to_string(),
                summary_markdown: "EU region is now live!".to_string(),
                details_path: "/announcements/4".to_string(),
                incident_number: String::new(),
                severity_name: None,
                severity_color: None,
                state_name: None,
                state_color: None,
                note_markdown: None,
                postmortem_markdown: None,
                posted_at: None,
                starts_at: None,
                ends_at: None,
                incident_labels: Vec::new(),
                incident_custom_fields: IncidentCustomFields::default(),
                monitor_ids: Vec::new(),
                incident_reaches: None,
                explicit_page_ids: None,
                already_notified_pages: HashSet::new(),
                incident_id: None,
                episode_id: None,
                scheduled_maintenance_id: None,
                announcement_id: Some(Uuid::new_v4()),
            },
            &["New EU Region", "EU region is now live!"],
        ),
        (
            SubscriberNotificationJobKind::AnnouncementUpdated,
            EventNotificationPayload {
                project_id: page.project_id,
                title: "New EU Region".to_string(),
                description_markdown: "Updated launch schedule".to_string(),
                summary_markdown: "Updated launch schedule".to_string(),
                details_path: "/announcements/4".to_string(),
                incident_number: String::new(),
                severity_name: None,
                severity_color: None,
                state_name: None,
                state_color: None,
                note_markdown: None,
                postmortem_markdown: None,
                posted_at: None,
                starts_at: None,
                ends_at: None,
                incident_labels: Vec::new(),
                incident_custom_fields: IncidentCustomFields::default(),
                monitor_ids: Vec::new(),
                incident_reaches: None,
                explicit_page_ids: None,
                already_notified_pages: HashSet::new(),
                incident_id: None,
                episode_id: None,
                scheduled_maintenance_id: None,
                announcement_id: Some(Uuid::new_v4()),
            },
            &["New EU Region", "Updated launch schedule"],
        ),
    ];

    assert_eq!(
        cases.len(),
        15,
        "all 15 Subscriber*.hbs templates must be tested"
    );
    for (kind, payload, expected_snippets) in cases {
        let (email_vars, plain_vars) = build_event_template_vars(
            &EventRenderContext {
                kind,
                page: &page,
                payload: &payload,
                resources_names: &resources,
                details_url: "https://status.acme.test/details",
                unsubscribe_url: "https://status.acme.test/unsub",
            },
            "Acme Status",
            &en,
        );
        let html =
            render_email_template(kind.meta().default_hbs_template, &Value::Object(email_vars))?;
        for snippet in expected_snippets {
            assert!(
                html.contains(snippet),
                "template {} missing expected snippet {snippet:?}:\n{html}",
                kind.meta().default_hbs_template
            );
        }
        // Plain vars must never contain rendered HTML tags for SMS/Slack/Teams custom templates
        if let Some(note_plain) = plain_vars.get("note").and_then(Value::as_str) {
            assert!(
                !note_plain.contains("<p>"),
                "plain note var must not contain HTML for {kind:?}: {note_plain}"
            );
        }
        if let Some(desc_plain) = plain_vars
            .get("incidentDescription")
            .and_then(Value::as_str)
        {
            assert!(
                !desc_plain.contains("<p>"),
                "plain description var must not contain HTML for {kind:?}: {desc_plain}"
            );
        }
        // No raw RFC 3339 timestamps in scheduledAt
        if let Some(sched) = plain_vars.get("scheduledAt").and_then(Value::as_str) {
            assert!(
                !sched.contains("+00:00"),
                "scheduledAt must be formatted in subscriberTimezones, got {sched}"
            );
        }
    }
    Ok(())
}

/// A page in English whose subscribers read its dates in `zones`.
fn page_dated_in(zones: &Value) -> LoadedStatusPage {
    LoadedStatusPage {
        id: Uuid::new_v4(),
        project_id: Uuid::new_v4(),
        name: "Acme Status".to_string(),
        is_public: true,
        url: "https://status.acme.test".to_string(),
        logo_url: String::new(),
        footer_text: String::new(),
        default_language: "en".to_string(),
        smtp_config_id: None,
        call_sms_config_id: None,
        send_subscriber_notifications: true,
        allow_choose_resources: false,
        allow_choose_event_types: false,
        limit_to_private_users: false,
        allowed_email_domains: Vec::new(),
        subscriber_timezones: parse_subscriber_timezones(Some(zones)),
        only_show_scoped_incidents: false,
    }
}

/// A page's own report template is one text for all (#14698): its values are in the page's
/// language, OneUptime's own report and its subject in the reader's.
#[test]
fn a_report_in_a_page_s_own_template_is_written_in_the_page_s_language(
) -> Result<(), Box<dyn std::error::Error>> {
    let sent_at = Utc
        .with_ymd_and_hms(2026, 8, 1, 10, 0, 0)
        .single()
        .ok_or("no such time")?;
    let period = resolve_status_page_report_period(Some("Rolling"), None, Some(7), None, sent_at);
    let report = ComputedStatusPageReport {
        total_resources: 0,
        total_incidents: 0,
        has_uptime: false,
        average_uptime_percent: EMPTY_VALUE_MARK.to_string(),
        total_downtime_minutes: None,
        has_groups: false,
        resources: Vec::new(),
        groups: Vec::new(),
        group_metrics: HashMap::new(),
    };
    let page = page_dated_in(&json!([]));
    let in_german = |is_own_template: bool| {
        let (vars, subject) = report_email_words(&page, &period, &report, "de", is_own_template);
        (vars["report"]["reportPeriodName"].clone(), subject)
    };
    let subject = "[Bericht] Acme Status".to_string();
    assert_eq!(in_german(true), (json!("the last 7 days"), subject.clone()));
    assert_eq!(in_german(false), (json!("die letzten 7 Tage"), subject));
    Ok(())
}

/// A maintenance's dates (#14871): in OneUptime's own message in its reader's language, and
/// its start in each of the page's time zones - or in Node's six when it chose none.
#[test]
fn a_maintenance_is_dated_in_the_reader_s_language_and_the_page_s_time_zones(
) -> Result<(), Box<dyn std::error::Error>> {
    let starts_at = Utc
        .with_ymd_and_hms(2026, 12, 20, 2, 0, 0)
        .single()
        .ok_or("no such time")?;
    let event = EventNotificationPayload {
        project_id: Uuid::new_v4(),
        title: "Database upgrade".to_string(),
        description_markdown: String::new(),
        summary_markdown: String::new(),
        details_path: "/scheduled-events/1".to_string(),
        incident_number: String::new(),
        severity_name: None,
        severity_color: None,
        state_name: None,
        state_color: None,
        note_markdown: None,
        postmortem_markdown: None,
        posted_at: Some(starts_at),
        starts_at: Some(starts_at),
        ends_at: None,
        incident_labels: Vec::new(),
        incident_custom_fields: IncidentCustomFields::default(),
        monitor_ids: Vec::new(),
        incident_reaches: None,
        explicit_page_ids: None,
        already_notified_pages: HashSet::new(),
        incident_id: None,
        episode_id: None,
        scheduled_maintenance_id: Some(Uuid::new_v4()),
        announcement_id: None,
    };
    let kind = SubscriberNotificationJobKind::ScheduledMaintenanceCreated;
    let vars = |page: &LoadedStatusPage, event: &EventNotificationPayload, language: &str| {
        let translator = ServerTranslator::for_reader(Some(language));
        build_event_template_vars(
            &EventRenderContext {
                kind,
                page,
                payload: event,
                resources_names: &[],
                details_url: "",
                unsubscribe_url: "",
            },
            "",
            &translator,
        )
    };

    // A page that chose two zones, one of them twice, and one that is none.
    let two = page_dated_in(&json!([
        "America/New_York",
        "Asia/Tokyo",
        "Nowhere/Else",
        "Asia/Tokyo"
    ]));
    let (html, text) = vars(&two, &event, "de");
    assert_eq!(
        html["scheduledAt"],
        "19. Dez. 2026, 9:00 PM EST<br/>20. Dez. 2026, 11:00 AM JST"
    );
    assert_eq!(
        text["scheduledAt"],
        "19. Dez. 2026, 9:00 PM EST, 20. Dez. 2026, 11:00 AM JST"
    );
    assert_eq!(text["scheduledStartTime"], "20. Dez. 2026, 2:00 AM UTC");
    assert_eq!(text["scheduledEndTime"], "");
    assert_eq!(html["postedAt"], "20. Dez. 2026, 2:00 AM UTC");

    // One that chose none: Node's six.
    let none = page_dated_in(&json!([]));
    let (html, _) = vars(&none, &event, "en");
    assert_eq!(
        html["scheduledAt"],
        "Dec 20, 2026, 2:00 AM UTC<br/>Dec 20, 2026, 2:00 AM GMT<br/>\
         Dec 19, 2026, 9:00 PM EST<br/>Dec 19, 2026, 6:00 PM PST<br/>\
         Dec 20, 2026, 7:30 AM IST<br/>Dec 20, 2026, 1:00 PM AEDT"
    );

    // Slack and Teams say when it starts.
    let copy = build_localized_default_copy(
        &EventRenderContext {
            kind,
            page: &two,
            payload: &event,
            resources_names: &[],
            details_url: "",
            unsubscribe_url: "",
        },
        &ServerTranslator::for_reader(Some("de")),
        false,
    );
    let line = "Geplanter Termin:* 20. Dez. 2026, 2:00 AM UTC";
    assert!(copy.slack_text.contains(line), "{}", copy.slack_text);
    let line = "Geplanter Termin:** 20. Dez. 2026, 2:00 AM UTC";
    assert!(
        copy.teams_markdown.contains(line),
        "{}",
        copy.teams_markdown
    );

    // So does an incident's date and time field, on a line of its own.
    let incident = EventNotificationPayload {
        incident_id: Some(Uuid::new_v4()),
        scheduled_maintenance_id: None,
        incident_custom_fields: IncidentCustomFields(vec![IncidentCustomField {
            name: "Next update".to_string(),
            variable_key: Some("nextUpdate".to_string()),
            field_type: Some("DateTime".to_string()),
            is_included: true,
            value: Some(json!("2026-12-20T02:00:00.000Z")),
        }]),
        ..event
    };
    let copy = build_localized_default_copy(
        &EventRenderContext {
            kind: SubscriberNotificationJobKind::IncidentCreated,
            page: &two,
            payload: &incident,
            resources_names: &[],
            details_url: "",
            unsubscribe_url: "",
        },
        &ServerTranslator::for_reader(Some("de")),
        false,
    );
    let dates = "Dec 19, 2026, 9:00 PM EST, Dec 20, 2026, 11:00 AM JST";
    let (slack, teams) = (
        format!("\n*Next update:* {dates}\n"),
        format!("\n**Next update:** {dates}\n"),
    );
    assert!(copy.slack_text.contains(&slack), "{}", copy.slack_text);
    assert!(
        copy.teams_markdown.contains(&teams),
        "{}",
        copy.teams_markdown
    );
    Ok(())
}

#[test]
fn webhook_payloads_match_node_documented_contract_golden() -> Result<(), Box<dyn std::error::Error>>
{
    let page = LoadedStatusPage {
        id: Uuid::parse_str("11111111-1111-4111-8111-111111111111")?,
        project_id: Uuid::new_v4(),
        name: "Acme Status".to_string(),
        is_public: true,
        url: "https://status.acme.test".to_string(),
        logo_url: String::new(),
        footer_text: String::new(),
        default_language: "en".to_string(),
        smtp_config_id: None,
        call_sms_config_id: None,
        send_subscriber_notifications: true,
        allow_choose_resources: false,
        allow_choose_event_types: false,
        limit_to_private_users: false,
        allowed_email_domains: Vec::new(),
        subscriber_timezones: vec!["UTC".to_string()],
        only_show_scoped_incidents: false,
    };
    let cf = IncidentCustomFields(vec![IncidentCustomField {
        name: "Region".to_string(),
        variable_key: Some("region".to_string()),
        field_type: Some("Text".to_string()),
        is_included: true,
        value: Some(json!("us-east-1")),
    }]);

    let inc_id = Uuid::parse_str("22222222-2222-4222-8222-222222222222")?;
    let inc_payload = EventNotificationPayload {
        project_id: page.project_id,
        title: "Checkout Outage".to_string(),
        description_markdown: "Checkout returns 500".to_string(),
        summary_markdown: "Checkout returns 500".to_string(),
        details_path: format!("/incidents/{inc_id}"),
        incident_number: "99".to_string(),
        severity_name: Some("Critical".to_string()),
        severity_color: Some("#ef4444".to_string()),
        state_name: Some("Investigating".to_string()),
        state_color: Some("#f59e0b".to_string()),
        note_markdown: None,
        postmortem_markdown: Some("Postmortem details".to_string()),
        posted_at: None,
        starts_at: None,
        ends_at: None,
        incident_labels: Vec::new(),
        incident_custom_fields: cf,
        monitor_ids: Vec::new(),
        incident_reaches: None,
        explicit_page_ids: None,
        already_notified_pages: HashSet::new(),
        incident_id: Some(inc_id),
        episode_id: None,
        scheduled_maintenance_id: None,
        announcement_id: None,
    };
    let wh = build_subscriber_webhook_payload(
        SubscriberNotificationJobKind::IncidentPostmortemPublished,
        &page,
        &inc_payload,
        "Checkout API",
        "https://status.acme.test/incidents/22222222-2222-4222-8222-222222222222",
        "https://status.acme.test/unsubscribe/sub-tok",
    );
    assert_eq!(wh["eventType"], "IncidentPostmortemPublished");
    assert_eq!(wh["data"]["incidentId"], inc_id.to_string());
    assert_eq!(wh["data"]["incidentNumber"], "99");
    assert_eq!(wh["data"]["incidentTitle"], "Checkout Outage");
    assert_eq!(wh["data"]["incidentDescription"], "Checkout returns 500");
    assert_eq!(wh["data"]["incidentSeverity"], "Critical");
    assert_eq!(wh["data"]["incidentState"], "Investigating");
    assert_eq!(wh["data"]["resourcesAffected"], "Checkout API");
    assert_eq!(wh["data"]["postmortemNote"], "Postmortem details");
    assert_eq!(
        wh["data"]["customFields"]["region"],
        json!({ "name": "Region", "type": "Text", "value": "us-east-1" })
    );
    assert_eq!(
        wh["data"]["detailsUrl"],
        "https://status.acme.test/incidents/22222222-2222-4222-8222-222222222222"
    );
    // Concise aliases preserved alongside Node's keys
    assert_eq!(wh["data"]["title"], "Checkout Outage");

    let ep_id = Uuid::parse_str("33333333-3333-4333-8333-333333333333")?;
    let ep_payload = EventNotificationPayload {
        incident_id: None,
        episode_id: Some(ep_id),
        ..inc_payload.clone()
    };
    let ep_wh = build_subscriber_webhook_payload(
        SubscriberNotificationJobKind::EpisodeCreated,
        &page,
        &ep_payload,
        "Checkout API",
        "https://status.acme.test/incidents/ep",
        "https://status.acme.test/unsub",
    );
    assert_eq!(ep_wh["data"]["episodeId"], ep_id.to_string());
    assert_eq!(ep_wh["data"]["episodeTitle"], "Checkout Outage");
    assert_eq!(ep_wh["data"]["episodeDescription"], "Checkout returns 500");
    assert_eq!(ep_wh["data"]["incidentSeverity"], "Critical");
    assert_eq!(ep_wh["data"]["incidentState"], "Investigating");
    assert_eq!(ep_wh["data"]["resourcesAffected"], "Checkout API");

    let sm_id = Uuid::parse_str("44444444-4444-4444-8444-444444444444")?;
    let dt = Utc
        .with_ymd_and_hms(2026, 12, 20, 2, 0, 0)
        .single()
        .ok_or("invalid dt")?;
    let sm_payload = EventNotificationPayload {
        incident_id: None,
        scheduled_maintenance_id: Some(sm_id),
        starts_at: Some(dt),
        ends_at: Some(dt + ChronoDuration::hours(1)),
        ..inc_payload
    };
    let sm_wh = build_subscriber_webhook_payload(
        SubscriberNotificationJobKind::ScheduledMaintenanceCreated,
        &page,
        &sm_payload,
        "Checkout API",
        "https://status.acme.test/scheduled-events/sm",
        "https://status.acme.test/unsub",
    );
    assert_eq!(sm_wh["data"]["scheduledMaintenanceId"], sm_id.to_string());
    assert_eq!(
        sm_wh["data"]["scheduledMaintenanceTitle"],
        "Checkout Outage"
    );
    assert_eq!(
        sm_wh["data"]["scheduledMaintenanceDescription"],
        "Checkout returns 500"
    );
    assert_eq!(sm_wh["data"]["scheduledMaintenanceState"], "Investigating");
    assert_eq!(sm_wh["data"]["resourcesAffected"], "Checkout API");
    assert!(sm_wh["data"]["scheduledStartTime"]
        .as_str()
        .is_some_and(|s| s.contains("Dec 20, 2026")));
    Ok(())
}

#[test]
fn report_period_and_dst_safe_schedule_match_node() -> Result<(), Box<dyn std::error::Error>> {
    // 1. DST spring-forward in America/New_York (2026-03-08 02:00 jumps to 03:00):
    // A daily 09:00 EST report on Mar 7 must land at 09:00 EDT on Mar 8 (13:00 UTC, NOT 14:00 UTC).
    let ny: Tz = "America/New_York".parse()?;
    let mar7_9am_est = ny
        .with_ymd_and_hms(2026, 3, 7, 9, 0, 0)
        .single()
        .ok_or("mar7")?
        .with_timezone(&Utc);
    let daily = json!({ "intervalType": "Day", "intervalCount": { "value": 1 } });
    let next = compute_next_report_date(
        mar7_9am_est,
        Some(&daily),
        Some("America/New_York"),
        mar7_9am_est,
    );
    let next_local = next.with_timezone(&ny);
    assert_eq!(next_local.month(), 3);
    assert_eq!(next_local.day(), 8);
    assert_eq!(
        next_local.hour(),
        9,
        "local wall-clock hour must stay 09:00 across DST"
    );
    assert_eq!(next_local.minute(), 0);

    // 2. PreviousCalendarPeriod monthly report sent on Aug 1 2026 02:00 UTC in America/New_York
    // is actually Jul 31 22:00 EDT -> previous full calendar month in NY is June 2026!
    // Sent on Aug 1 2026 10:00 UTC (Aug 1 06:00 EDT) -> previous full calendar month is July 2026!
    let aug1_morning_utc = Utc
        .with_ymd_and_hms(2026, 8, 1, 10, 0, 0)
        .single()
        .ok_or("aug1")?;
    let monthly = json!({ "intervalType": "Month", "intervalCount": { "value": 1 } });
    let period = resolve_status_page_report_period(
        Some("PreviousCalendarPeriod"),
        Some(&monthly),
        Some(30),
        Some("America/New_York"),
        aug1_morning_utc,
    );
    let english = period.texts(&ServerTranslator::for_reader(Some("en")));
    assert_eq!(english.period_name, "July 2026");
    assert_eq!(english.start_date, "Jul 1, 2026");
    assert_eq!(english.end_date, "Jul 31, 2026");
    assert_eq!(english.report_dates, "Jul 1, 2026 - Jul 31, 2026");
    assert_eq!(period.timezone, "America/New_York");

    // 3. Each period's name and dates in its reader's language + Slack mrkdwn conversion
    let rolling = resolve_status_page_report_period(
        Some("Rolling"),
        None,
        Some(7),
        Some("Europe/Paris"),
        aug1_morning_utc,
    );
    let calendar = |unit: &str, count: i64| {
        let interval = json!({ "intervalType": unit, "intervalCount": { "value": count } });
        resolve_status_page_report_period(
            Some("PreviousCalendarPeriod"),
            Some(&interval),
            None,
            Some("Europe/Paris"),
            aug1_morning_utc,
        )
    };
    let (week, year, quarter) = (
        calendar("Week", 1),
        calendar("Year", 1),
        calendar("Month", 3),
    );
    for (period, language, name, dates) in [
        (
            &rolling,
            "en",
            "the last 7 days",
            "7 days (Jul 25, 2026 - Aug 1, 2026)",
        ),
        (
            &rolling,
            "de",
            "die letzten 7 Tage",
            "7 Tage (25. Juli 2026 – 1. Aug. 2026)",
        ),
        (&period, "de", "Juli 2026", "1. Juli 2026 – 31. Juli 2026"),
        (&period, "ja", "2026年7月", "2026年7月1日～2026年7月31日"),
        (
            &week,
            "en",
            "the week of Jul 20, 2026",
            "Jul 20, 2026 - Jul 26, 2026",
        ),
        // A day of a report has the month's short name, as Node's "MMM D, YYYY" asked
        // Intl for: Persian's has no ezafe, where its long name, "ژانویهٔ", has one.
        (&year, "fa", "۲۰۲۵", "۱ ژانویه ۲۰۲۵ تا ۳۱ دسامبر ۲۰۲۵"),
        (
            &quarter,
            "en",
            "May 1, 2026 - Jul 31, 2026",
            "May 1, 2026 - Jul 31, 2026",
        ),
    ] {
        let texts = period.texts(&ServerTranslator::plain(Some(language)));
        assert_eq!(
            (texts.period_name.as_str(), texts.report_dates.as_str()),
            (name, dates),
            "{language}"
        );
    }
    assert_eq!(
        markdown_to_slack_mrkdwn("## Outage\nSee [status](https://status.acme.test) **now**."),
        "*Outage*\nSee <https://status.acme.test|status> *now*."
    );
    Ok(())
}

#[tokio::test]
async fn live_pg_announcements_and_grouped_reports_with_monitor_groups_and_incidents(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (pg_service, mail_service, sent_emails) = recording_mail_service(&pool);
    let cache: Arc<dyn ou_cache::CacheBackend> = Arc::new(ou_cache::LocalCacheBackend::new(128));
    let deps = ExecutorDeps::new(pool.clone(), pg_service, cache).with_mail_service(mail_service);
    let now = Utc::now();

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Wave4 Report Co', $2)"#,
    )
    .bind(project_id)
    .bind(format!("w4-rep-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    // Two status pages: picked page (page_a) and unpicked page (page_b)
    let page_a = Uuid::new_v4();
    let page_b = Uuid::new_v4();
    for (pid, name) in [(page_a, "Primary Status"), (page_b, "Secondary Status")] {
        sqlx::query(
            r#"INSERT INTO "StatusPage"
               ("_id", "version", "projectId", "name", "slug", "isPublicStatusPage",
                "enableEmailSubscribers", "sendSubscriberNotifications",
                "showAnnouncementsOnStatusPage", "showIncidentsOnStatusPage",
                "isReportEnabled", "sendNextReportBy", "reportDataInDays",
                "reportPeriodType", "reportTimezone", "reportRecurringInterval")
               VALUES ($1, 1, $2, $3, $4, TRUE, TRUE, TRUE, TRUE, TRUE,
                       TRUE, $5, 7, 'Rolling', 'UTC', '{"intervalType":"Week","intervalCount":{"value":1}}'::jsonb)"#,
        )
        .bind(pid)
        .bind(project_id)
        .bind(name)
        .bind(format!("sp-{}", pid.simple()))
        .bind(now - ChronoDuration::minutes(2))
        .execute(&pool)
        .await?;
    }

    // Subscribers on both pages
    let sub_a = Uuid::new_v4();
    let sub_b = Uuid::new_v4();
    for (sid, pid, email) in [
        (sub_a, page_a, "sub-a@wave4.test"),
        (sub_b, page_b, "sub-b@wave4.test"),
    ] {
        sqlx::query(
            r#"INSERT INTO "StatusPageSubscriber"
               ("_id", "version", "projectId", "statusPageId", "subscriberEmail",
                "isSubscriptionConfirmed", "isUnsubscribed",
                "isSubscribedToAllResources", "isSubscribedToAllEventTypes")
               VALUES ($1, 1, $2, $3, $4, TRUE, FALSE, TRUE, TRUE)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(pid)
        .bind(email)
        .execute(&pool)
        .await?;
    }

    // 1. Announcement attached ONLY to page_a (via AnnouncementStatusPage."announcementId")
    let ann_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageAnnouncement"
           ("_id", "version", "projectId", "title", "description", "showAnnouncementAt",
            "shouldStatusPageSubscribersBeNotified", "subscriberNotificationStatus")
           VALUES ($1, 1, $2, 'Q4 Upgrade Window', 'Details of Q4 upgrade', $3, TRUE, 'Pending')"#,
    )
    .bind(ann_id)
    .bind(project_id)
    .bind(now - ChronoDuration::minutes(5))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AnnouncementStatusPage" ("announcementId", "statusPageId")
           VALUES ($1, $2)"#,
    )
    .bind(ann_id)
    .bind(page_a)
    .execute(&pool)
    .await?;

    let ann_processed = run_subscriber_notification_job(
        &deps,
        &JobDeadline::none(),
        SubscriberNotificationJobKind::AnnouncementCreated,
    )
    .await?;
    assert_eq!(ann_processed, 1);
    let ann_status: String = sqlx::query_scalar(
        r#"SELECT "subscriberNotificationStatus" FROM "StatusPageAnnouncement" WHERE "_id" = $1"#,
    )
    .bind(ann_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        ann_status, "Success",
        "announcement must reach subscribers on picked status page (never Skipped)"
    );
    {
        let emails = sent_emails.lock().await;
        assert_eq!(emails.len(), 1, "only page_a subscriber should be emailed");
        assert_eq!(emails[0].0, "sub-a@wave4.test");
        assert!(emails[0].1.contains("Q4 Upgrade Window"), "{}", emails[0].1);
    }

    // 2. Grouped report with a MonitorGroup (2 monitors with overlapping downtime) + StatusPageGroup + Incident
    let mon_ok = Uuid::new_v4();
    let mon_down = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus"
           ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority")
           VALUES ($1, 1, $3, 'Operational', 'op', '#00ff00', TRUE, 1),
                  ($2, 1, $3, 'Offline', 'off', '#ff0000', FALSE, 2)"#,
    )
    .bind(mon_ok)
    .bind(mon_down)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageDownMonitorStatus" ("statusPageId", "monitorStatusId")
           VALUES ($1, $2)"#,
    )
    .bind(page_a)
    .bind(mon_down)
    .execute(&pool)
    .await?;

    let m1 = Uuid::new_v4();
    let m2 = Uuid::new_v4();
    for (mid, name) in [(m1, "Edge EU"), (m2, "Edge US")] {
        sqlx::query(
            r#"INSERT INTO "Monitor"
               ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
               VALUES ($1, 1, $2, $3, $4, 'Website', $5)"#,
        )
        .bind(mid)
        .bind(project_id)
        .bind(name)
        .bind(format!("m-{}", mid.simple()))
        .bind(mon_ok)
        .execute(&pool)
        .await?;
    }
    let mg_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorGroup" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Edge Fleet', $3)"#,
    )
    .bind(mg_id)
    .bind(project_id)
    .bind(format!("mg-{}", mg_id.simple()))
    .execute(&pool)
    .await?;
    for mid in [m1, m2] {
        sqlx::query(
            r#"INSERT INTO "MonitorGroupResource" ("_id", "version", "projectId", "monitorGroupId", "monitorId")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(mg_id)
        .bind(mid)
        .execute(&pool)
        .await?;
    }

    // Overlapping downtime: m1 down [now-2h, now-1h], m2 down [now-90m, now-30m] -> union = 90m!
    let day_start = now - ChronoDuration::hours(24);
    for (mid, d_start, d_end) in [
        (
            m1,
            now - ChronoDuration::minutes(120),
            now - ChronoDuration::minutes(60),
        ),
        (
            m2,
            now - ChronoDuration::minutes(90),
            now - ChronoDuration::minutes(30),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatusTimeline"
               ("_id", "version", "projectId", "monitorId", "monitorStatusId", "startsAt", "endsAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6),
                      ($7, 1, $2, $3, $8, $6, $9),
                      ($10, 1, $2, $3, $4, $9, $11)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(mid)
        .bind(mon_ok)
        .bind(day_start)
        .bind(d_start)
        .bind(Uuid::new_v4())
        .bind(mon_down)
        .bind(d_end)
        .bind(Uuid::new_v4())
        .bind(now)
        .execute(&pool)
        .await?;
    }

    let sp_group = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageGroup"
           ("_id", "version", "projectId", "statusPageId", "name", "slug", "order")
           VALUES ($1, 1, $2, $3, 'Core Infrastructure', 'core-infra', 1)"#,
    )
    .bind(sp_group)
    .bind(project_id)
    .bind(page_a)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "StatusPageResource"
           ("_id", "version", "projectId", "statusPageId", "monitorGroupId",
            "statusPageGroupId", "displayName", "order")
           VALUES ($1, 1, $2, $3, $4, $5, 'Edge Fleet Resource', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(page_a)
    .bind(mg_id)
    .bind(sp_group)
    .execute(&pool)
    .await?;

    // Visible incident affecting m1 during the period
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "isCreatedState", "order")
           VALUES ($1, 1, $2, 'Investigating', 'inv', '#ff0000', TRUE, 1)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Major', 'maj', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident"
           ("_id", "version", "projectId", "title", "description", "slug",
            "currentIncidentStateId", "incidentSeverityId", "isVisibleOnStatusPage", "createdAt")
           VALUES ($1, 1, $2, 'Edge Blip', 'Brief blip', $3, $4, $5, TRUE, $6)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(format!("inc-{}", inc_id.simple()))
    .bind(inc_state)
    .bind(inc_sev)
    .bind(now - ChronoDuration::hours(1))
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(inc_id)
        .bind(m1)
        .execute(&pool)
        .await?;

    let loaded = load_eligible_status_pages(
        &pool,
        "https://oneuptime.test",
        project_id,
        &[page_a],
        "isReportEnabled",
    )
    .await?;
    let period =
        resolve_status_page_report_period(Some("Rolling"), None, Some(7), Some("UTC"), now);
    let computed = build_status_page_report_data(&pool, &loaded[0], &period).await?;
    assert!(computed.has_groups, "report must detect StatusPageGroup");
    assert!(
        computed.has_uptime,
        "monitor group must be measured, not Not monitored"
    );
    assert_eq!(computed.total_incidents, 1);
    assert_eq!(computed.resources.len(), 1);
    assert_eq!(
        computed.resources[0].total_incident_count, 1,
        "per-resource incident count must count incidents on monitor group members"
    );
    // Merged downtime of [now-120m, now-60m] U [now-90m, now-30m] = 90 minutes = 1 hour, 30 minutes
    assert_eq!(computed.resources[0].downtime_minutes, Some(90));

    let tr = ServerTranslator::for_reader(Some("en"));
    let vars = computed.to_template_vars(&loaded[0], &period, &tr);
    assert_eq!(vars["report"]["hasGroups"], true);
    assert!(vars["report"]["reportDates"]
        .as_str()
        .is_some_and(|s| !s.is_empty()));
    let rows = vars["report"]["rows"]
        .as_array()
        .ok_or("missing report.rows")?;
    assert_eq!(rows.len(), 2, "1 group row + 1 nested resource row");
    assert_eq!(rows[0]["isGroup"], true);
    assert_eq!(rows[0]["name"], "Core Infrastructure");
    assert_eq!(rows[0]["totalIncidentCount"], 1);
    assert_eq!(rows[1]["isGroup"], false);
    assert_eq!(rows[1]["depth"], 1);
    assert_eq!(rows[1]["indentInPixels"], 16);

    // Its figures are in its reader's language (#14902), the page's, a group's and a
    // resource's.
    let german = ServerTranslator::for_reader(Some("de"));
    let written = computed.to_template_vars(&loaded[0], &period, &german);
    let report = &written["report"];
    assert_eq!(
        report["totalDowntimeInHoursAndMinutes"],
        "1\u{00a0}Stunde, 30\u{00a0}Minuten"
    );
    let english = vars["report"]["averageUptimePercent"].as_str();
    let percent = english.map(|text| text.replace('.', ",").replace('%', "\u{00a0}%"));
    assert_eq!(report["averageUptimePercent"].as_str(), percent.as_deref());
    for row in [&report["rows"][0], &report["rows"][1]] {
        assert_eq!(
            row["downtimeInHoursAndMinutes"],
            "1\u{00a0}Stunde, 30\u{00a0}Minuten"
        );
        assert!(
            row["uptimePercentAsString"]
                .as_str()
                .is_some_and(|text| text.contains(',') && text.ends_with("\u{00a0}%")),
            "{row}"
        );
    }

    let rendered = render_email_template("StatusPageSubscriberReport.hbs", &Value::Object(vars))?;
    assert!(rendered.contains("Breakdown by group"), "{rendered}");
    assert!(rendered.contains("Core Infrastructure"), "{rendered}");
    assert!(rendered.contains("Edge Fleet Resource"), "{rendered}");
    Ok(())
}

/// The addresses emailed since the log was last cleared, sorted, and the log cleared.
async fn take_recipients(sent: &SentEmailLog) -> Vec<String> {
    let mut log = sent.lock().await;
    let mut to: Vec<String> = log.iter().map(|(to, _)| to.clone()).collect();
    log.clear();
    to.sort();
    to
}

/// A maintenance event, its notes and its state changes reach only the status pages picked on
/// it, as Node's `getStatusPagesToSendNotification(event.statusPages)` did: with none picked,
/// no page is told, though its monitors stand on pages.
#[tokio::test]
async fn live_pg_a_maintenance_event_reaches_only_the_pages_picked_on_it(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Maintenance Scope Co', $2)"#,
    )
    .bind(project_id)
    .bind(format!("sm-scope-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let operational = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus"
           ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority")
           VALUES ($1, 1, $2, 'Operational', 'op', '#00ff00', TRUE, 1)"#,
    )
    .bind(operational)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let monitor = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor"
           ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES ($1, 1, $2, 'Checkout', $3, 'Website', $4)"#,
    )
    .bind(monitor)
    .bind(project_id)
    .bind(format!("m-{}", monitor.simple()))
    .bind(operational)
    .execute(&pool)
    .await?;
    let page = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage"
           ("_id", "version", "projectId", "name", "slug", "isPublicStatusPage",
            "enableEmailSubscribers", "sendSubscriberNotifications")
           VALUES ($1, 1, $2, 'Customers', $3, TRUE, TRUE, TRUE)"#,
    )
    .bind(page)
    .bind(project_id)
    .bind(format!("sp-{}", page.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageResource"
           ("_id", "version", "projectId", "statusPageId", "monitorId", "displayName", "order")
           VALUES ($1, 1, $2, $3, $4, 'Checkout', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(page)
    .bind(monitor)
    .execute(&pool)
    .await?;
    let state = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState"
           ("_id", "version", "projectId", "name", "slug", "color", "isScheduledState", "order")
           VALUES ($1, 1, $2, 'Scheduled', 'sched', '#3b82f6', TRUE, 1)"#,
    )
    .bind(state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let event = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance"
           ("_id", "version", "projectId", "title", "description", "slug",
            "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "isVisibleOnStatusPage")
           VALUES ($1, 1, $2, 'Database upgrade', 'Kept off the status pages', $3,
                   $4, $5, $6, TRUE)"#,
    )
    .bind(event)
    .bind(project_id)
    .bind(format!("sm-{}", event.simple()))
    .bind(state)
    .bind(now + ChronoDuration::hours(4))
    .bind(now + ChronoDuration::hours(5))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceMonitor" ("scheduledMaintenanceId", "monitorId")
           VALUES ($1, $2)"#,
    )
    .bind(event)
    .bind(monitor)
    .execute(&pool)
    .await?;

    let kept_off = load_event_payload(
        &pool,
        SubscriberNotificationJobKind::ScheduledMaintenanceCreated,
        event,
        project_id,
        now,
    )
    .await?;
    assert!(
        kept_off.is_none(),
        "no page picked: nobody is told, though the monitor stands on a page"
    );

    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceStatusPage" ("scheduledMaintenanceId", "statusPageId")
           VALUES ($1, $2)"#,
    )
    .bind(event)
    .bind(page)
    .execute(&pool)
    .await?;
    let picked = load_event_payload(
        &pool,
        SubscriberNotificationJobKind::ScheduledMaintenanceCreated,
        event,
        project_id,
        now,
    )
    .await?
    .ok_or("the picked page is told")?;
    assert_eq!(picked.explicit_page_ids, Some(vec![page]));
    Ok(())
}

/// An episode reaches the status pages each of its incidents reaches through
/// its own scope (Node's `IncidentStatusPageScope.resolvePagesForIncidents`):
/// a scoped incident only the pages it is limited to that list its monitors,
/// an unscoped one every page of its monitors but those showing only scoped
/// incidents, a private one none. One scoped incident sends each address one
/// email across the pages. The same holds for the episode's notes, their
/// updates and its state changes.
#[tokio::test]
async fn live_pg_episode_notifications_reach_the_pages_each_member_incidents_scope_allows(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (pg_service, mail_service, sent_emails) = recording_mail_service(&pool);
    let cache: Arc<dyn ou_cache::CacheBackend> = Arc::new(ou_cache::LocalCacheBackend::new(128));
    let deps = ExecutorDeps::new(pool.clone(), pg_service, cache).with_mail_service(mail_service);

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Episode Scope Co', $2)"#,
    )
    .bind(project_id)
    .bind(format!("ep-scope-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let operational = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus"
           ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority")
           VALUES ($1, 1, $2, 'Operational', 'op', '#00ff00', TRUE, 1)"#,
    )
    .bind(operational)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let mut monitors = Vec::new();
    for name in ["Checkout", "Search", "Billing"] {
        let monitor = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Monitor"
               ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
               VALUES ($1, 1, $2, $3, $4, 'Website', $5)"#,
        )
        .bind(monitor)
        .bind(project_id)
        .bind(name)
        .bind(format!("m-{}", monitor.simple()))
        .bind(operational)
        .execute(&pool)
        .await?;
        monitors.push(monitor);
    }
    let (checkout, search, billing) = (monitors[0], monitors[1], monitors[2]);

    // Five pages, each listing one monitor: (name, monitor, only shows scoped incidents).
    let mut pages = HashMap::new();
    for (name, monitor, only_scoped) in [
        ("Alpha", checkout, false),
        ("Bravo", checkout, false),
        ("Charlie", search, true),
        ("Delta", search, false),
        ("Echo", billing, false),
    ] {
        let page = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "StatusPage"
               ("_id", "version", "projectId", "name", "slug", "isPublicStatusPage",
                "enableEmailSubscribers", "sendSubscriberNotifications",
                "showIncidentsOnStatusPage", "showEpisodesOnStatusPage",
                "onlyShowScopedIncidents")
               VALUES ($1, 1, $2, $3, $4, TRUE, TRUE, TRUE, TRUE, TRUE, $5)"#,
        )
        .bind(page)
        .bind(project_id)
        .bind(name)
        .bind(format!("sp-{}", page.simple()))
        .bind(only_scoped)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "StatusPageResource"
               ("_id", "version", "projectId", "statusPageId", "monitorId", "displayName", "order")
               VALUES ($1, 1, $2, $3, $4, $5, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(page)
        .bind(monitor)
        .bind(format!("{name} service"))
        .execute(&pool)
        .await?;
        pages.insert(name, page);
    }
    // One address on Alpha and on Delta; one of its own on every page.
    for (page, email) in [
        ("Alpha", "shared@episode.test"),
        ("Alpha", "alpha@episode.test"),
        ("Bravo", "bravo@episode.test"),
        ("Charlie", "charlie@episode.test"),
        ("Delta", "shared@episode.test"),
        ("Delta", "delta@episode.test"),
        ("Echo", "echo@episode.test"),
    ] {
        sqlx::query(
            r#"INSERT INTO "StatusPageSubscriber"
               ("_id", "version", "projectId", "statusPageId", "subscriberEmail",
                "isSubscriptionConfirmed", "isUnsubscribed",
                "isSubscribedToAllResources", "isSubscribedToAllEventTypes")
               VALUES ($1, 1, $2, $3, $4, TRUE, FALSE, TRUE, TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(pages[page])
        .bind(email)
        .execute(&pool)
        .await?;
    }

    let state = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState"
           ("_id", "version", "projectId", "name", "slug", "color", "isCreatedState", "order")
           VALUES ($1, 1, $2, 'Investigating', 'inv', '#ff0000', TRUE, 1)"#,
    )
    .bind(state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let severity = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity"
           ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Major', 'major', '#ff0000', 1)"#,
    )
    .bind(severity)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Checkout's incident is limited to Alpha and Echo (Echo lists none of its
    // monitors); Search's is not limited; Billing's is private.
    let episode = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode"
           ("_id", "version", "projectId", "title", "description", "currentIncidentStateId",
            "incidentSeverityId", "isVisibleOnStatusPage",
            "shouldStatusPageSubscribersBeNotifiedOnEpisodeCreated",
            "subscriberNotificationStatusOnEpisodeCreated")
           VALUES ($1, 1, $2, 'Storefront degraded', 'Several services are slow.', $3, $4,
                   TRUE, TRUE, 'Pending')"#,
    )
    .bind(episode)
    .bind(project_id)
    .bind(state)
    .bind(severity)
    .execute(&pool)
    .await?;
    for (monitor, scoped_to, is_private) in [
        (checkout, Some(vec![pages["Alpha"], pages["Echo"]]), false),
        (search, None, false),
        (billing, None, true),
    ] {
        let incident = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident"
               ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId",
                "incidentSeverityId", "isVisibleOnStatusPage", "isPrivate",
                "isScopedToStatusPages", "subscriberNotificationStatusOnIncidentCreated")
               VALUES ($1, 1, $2, 'Member incident', $3, $4, $5, TRUE, $6, $7, 'Success')"#,
        )
        .bind(incident)
        .bind(project_id)
        .bind(format!("inc-{}", incident.simple()))
        .bind(state)
        .bind(severity)
        .bind(is_private)
        .bind(scoped_to.is_some())
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(incident)
            .bind(monitor)
            .execute(&pool)
            .await?;
        for page in scoped_to.unwrap_or_default() {
            sqlx::query(
                r#"INSERT INTO "IncidentStatusPage" ("incidentId", "statusPageId") VALUES ($1, $2)"#,
            )
            .bind(incident)
            .bind(page)
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "IncidentEpisodeMember"
               ("_id", "version", "projectId", "incidentEpisodeId", "incidentId")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(episode)
        .bind(incident)
        .execute(&pool)
        .await?;
    }

    // Alpha (Checkout's scope) and Delta (Search's): never Bravo, which the
    // scope leaves out, Charlie, which shows only scoped incidents, or Echo,
    // which lists no monitor of a public incident; shared@ once, from Alpha.
    let expected = vec![
        "alpha@episode.test".to_string(),
        "delta@episode.test".to_string(),
        "shared@episode.test".to_string(),
    ];

    run_subscriber_notification_job(
        &deps,
        &JobDeadline::none(),
        SubscriberNotificationJobKind::EpisodeCreated,
    )
    .await?;
    assert_eq!(
        take_recipients(&sent_emails).await,
        expected,
        "episode created"
    );
    let status: String = sqlx::query_scalar(
        r#"SELECT "subscriberNotificationStatusOnEpisodeCreated" FROM "IncidentEpisode" WHERE "_id" = $1"#,
    )
    .bind(episode)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status, "Success");

    let note = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentEpisodePublicNote"
           ("_id", "version", "projectId", "incidentEpisodeId", "note", "postedAt", "isPublished",
            "shouldStatusPageSubscribersBeNotifiedOnNoteCreated",
            "subscriberNotificationStatusOnNoteCreated")
           VALUES ($1, 1, $2, $3, 'Checkout is back; search is still slow.', NOW(), TRUE, TRUE, 'Pending')"#,
    )
    .bind(note)
    .bind(project_id)
    .bind(episode)
    .execute(&pool)
    .await?;
    run_subscriber_notification_job(
        &deps,
        &JobDeadline::none(),
        SubscriberNotificationJobKind::EpisodeNoteCreated,
    )
    .await?;
    assert_eq!(take_recipients(&sent_emails).await, expected, "note posted");

    sqlx::query(
        r#"UPDATE "IncidentEpisodePublicNote"
           SET "subscriberNotificationStatusOnNoteUpdated" = 'Pending'
           WHERE "_id" = $1"#,
    )
    .bind(note)
    .execute(&pool)
    .await?;
    run_subscriber_notification_job(
        &deps,
        &JobDeadline::none(),
        SubscriberNotificationJobKind::EpisodeNoteUpdated,
    )
    .await?;
    assert_eq!(
        take_recipients(&sent_emails).await,
        expected,
        "note updated"
    );

    sqlx::query(
        r#"INSERT INTO "IncidentEpisodeStateTimeline"
           ("_id", "version", "projectId", "incidentEpisodeId", "incidentStateId",
            "shouldStatusPageSubscribersBeNotified", "subscriberNotificationStatus")
           VALUES ($1, 1, $2, $3, $4, TRUE, 'Pending')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(episode)
    .bind(state)
    .execute(&pool)
    .await?;
    run_subscriber_notification_job(
        &deps,
        &JobDeadline::none(),
        SubscriberNotificationJobKind::EpisodeStateChanged,
    )
    .await?;
    assert_eq!(
        take_recipients(&sent_emails).await,
        expected,
        "state changed"
    );
    Ok(())
}

/// A count is typed, and may be any number: the job works out some time, and goes on.
#[test]
fn intervals_of_any_count_make_a_time() -> Result<(), Box<dyn std::error::Error>> {
    let now = Utc
        .with_ymd_and_hms(2026, 12, 17, 10, 0, 0)
        .single()
        .ok_or("a time")?;
    for unit in ["Minute", "Hour", "Day", "Week", "Month", "Year"] {
        for count in [1_000_000_000, i64::from(i32::MAX), i64::MAX] {
            let interval = json!({ "intervalType": unit, "intervalCount": { "value": count } });
            // So long before the event, nobody is reminded.
            assert_eq!(
                compute_next_reminder_time(now, Some(&json!([interval])), now),
                None,
                "{unit} {count}"
            );
            let next = compute_next_report_date(now, Some(&interval), Some("UTC"), now);
            assert!(next > now, "{unit} {count}: {next}");
            for period in [None, Some("Previous Calendar Period")] {
                let shown = resolve_status_page_report_period(
                    period,
                    Some(&interval),
                    Some(i32::MAX),
                    Some("UTC"),
                    now,
                );
                assert!(shown.start_date <= shown.end_date, "{unit} {count}");
            }
        }
    }
    Ok(())
}

#[test]
fn a_color_with_other_letters_in_it_is_shown_with_white_text() {
    for color in ["aéaaa", "#é12a1", "é1", "#ффф", "цвет"] {
        assert_eq!(contrast_text_color(color), "#ffffff", "{color}");
    }
    assert_eq!(contrast_text_color("#ffffff"), "#000000");
    assert_eq!(contrast_text_color("#fff"), "#000000");
    assert_eq!(contrast_text_color("#1e293b"), "#ffffff");
}

#[test]
fn max_concurrent_sends_per_project_reads_env_and_defaults_to_two() {
    let empty = EnvSource::new();
    assert_eq!(max_concurrent_sends_per_project_from_env(&empty), 2);

    let mut custom = EnvSource::new();
    custom.set(
        SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT_ENV,
        "5",
    );
    assert_eq!(max_concurrent_sends_per_project_from_env(&custom), 5);

    let mut zero = EnvSource::new();
    zero.set(
        SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT_ENV,
        "0",
    );
    assert_eq!(max_concurrent_sends_per_project_from_env(&zero), 2);

    let mut bad = EnvSource::new();
    bad.set(
        SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT_ENV,
        "many",
    );
    assert_eq!(max_concurrent_sends_per_project_from_env(&bad), 2);
}

#[tokio::test]
async fn project_send_slots_cap_one_project_while_letting_other_projects_proceed(
) -> Result<(), Box<dyn std::error::Error>> {
    async fn verify_slots(semaphore: &Semaphore) -> Result<(), Box<dyn std::error::Error>> {
        let job_name = SubscriberNotificationJobKind::IncidentCreated.job_name();
        let project_a = Uuid::new_v4();
        let project_b = Uuid::new_v4();

        let ProjectSlotOutcome::Acquired(slot_a1) =
            take_project_slot(semaphore, job_name, project_a, 2).await
        else {
            return Err("first slot for project A must be acquired".into());
        };
        let ProjectSlotOutcome::Acquired(slot_a2) =
            take_project_slot(semaphore, job_name, project_a, 2).await
        else {
            return Err("second slot for project A must be acquired".into());
        };

        // Third concurrent send for project A sees project A busy.
        assert!(matches!(
            take_project_slot(semaphore, job_name, project_a, 2).await,
            ProjectSlotOutcome::Busy
        ));

        // Project B is unaffected by project A's full slots.
        let ProjectSlotOutcome::Acquired(slot_b1) =
            take_project_slot(semaphore, job_name, project_b, 2).await
        else {
            return Err("project B must not be blocked by project A".into());
        };

        // Releasing one slot for project A immediately opens a slot for project A again.
        release_project_slot(semaphore, slot_a1, job_name, project_a).await;
        let ProjectSlotOutcome::Acquired(slot_a3) =
            take_project_slot(semaphore, job_name, project_a, 2).await
        else {
            return Err("released slot for project A must be reusable".into());
        };

        release_project_slot(semaphore, slot_a2, job_name, project_a).await;
        release_project_slot(semaphore, slot_a3, job_name, project_a).await;
        release_project_slot(semaphore, slot_b1, job_name, project_b).await;
        Ok(())
    }

    let in_process = Semaphore::in_process();
    verify_slots(&in_process).await?;

    if let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") {
        let valkey = ou_cache::ValkeyCacheBackend::connect(&url).await?;
        let distributed = Semaphore::from_backend(Some(&valkey));
        verify_slots(&distributed).await?;
    }
    Ok(())
}

#[test]
fn localized_copy_all_job_kinds_report_periods_and_pure_helpers() {
    let now = Utc.with_ymd_and_hms(2026, 7, 15, 14, 30, 0).single();
    let Some(now) = now else {
        return;
    };
    let page = page_dated_in(&json!(["UTC"]));
    let payload = EventNotificationPayload {
        project_id: page.project_id,
        title: "Database Maintenance".to_string(),
        description_markdown: "**Details**".to_string(),
        summary_markdown: "Summary".to_string(),
        details_path: "/incidents/1".to_string(),
        incident_number: "INC-9".to_string(),
        severity_name: Some("Critical".to_string()),
        severity_color: Some("#ef4444".to_string()),
        state_name: Some("Resolved".to_string()),
        state_color: Some("#10b981".to_string()),
        note_markdown: Some("Note body".to_string()),
        postmortem_markdown: Some("Postmortem body".to_string()),
        posted_at: Some(now),
        starts_at: Some(now),
        ends_at: Some(now + ChronoDuration::hours(2)),
        incident_labels: vec!["db".to_string()],
        incident_custom_fields: IncidentCustomFields::default(),
        monitor_ids: Vec::new(),
        incident_reaches: None,
        explicit_page_ids: None,
        already_notified_pages: HashSet::new(),
        incident_id: Some(Uuid::new_v4()),
        episode_id: Some(Uuid::new_v4()),
        scheduled_maintenance_id: Some(Uuid::new_v4()),
        announcement_id: Some(Uuid::new_v4()),
    };
    let translator = ServerTranslator::plain(Some("en"));
    let all_kinds = [
        SubscriberNotificationJobKind::IncidentCreated,
        SubscriberNotificationJobKind::IncidentPostmortemPublished,
        SubscriberNotificationJobKind::IncidentNoteCreated,
        SubscriberNotificationJobKind::IncidentNoteUpdated,
        SubscriberNotificationJobKind::IncidentStateChanged,
        SubscriberNotificationJobKind::EpisodeCreated,
        SubscriberNotificationJobKind::EpisodeNoteCreated,
        SubscriberNotificationJobKind::EpisodeNoteUpdated,
        SubscriberNotificationJobKind::EpisodeStateChanged,
        SubscriberNotificationJobKind::ScheduledMaintenanceCreated,
        SubscriberNotificationJobKind::ScheduledMaintenanceNoteCreated,
        SubscriberNotificationJobKind::ScheduledMaintenanceNoteUpdated,
        SubscriberNotificationJobKind::ScheduledMaintenanceStateChanged,
        SubscriberNotificationJobKind::AnnouncementCreated,
        SubscriberNotificationJobKind::AnnouncementUpdated,
    ];
    for kind in all_kinds {
        for (res, is_rem) in [(&[][..], false), (&["API".to_string()][..], true)] {
            let render_ctx = EventRenderContext {
                kind,
                page: &page,
                payload: &payload,
                resources_names: res,
                details_url: "https://status.acme.test/d",
                unsubscribe_url: "https://status.acme.test/u",
            };
            let (ev, pv) = build_event_template_vars(&render_ctx, "Acme Status", &translator);
            assert!(ev.contains_key("statusPageName"));
            assert!(pv.contains_key("statusPageName"));
            let copy = build_localized_default_copy(&render_ctx, &translator, is_rem);
            assert!(!copy.email_subject.is_empty());
            assert!(!copy.sms_body.is_empty());
            assert!(!copy.slack_text.is_empty());
        }
    }

    // Report periods: Rolling 1 day + PreviousCalendarPeriod for Hour, Day, Week, Month, Year, multi-unit, unknown
    let roll1 = resolve_status_page_report_period(Some("Rolling"), None, Some(1), Some("UTC"), now);
    assert_eq!(roll1.texts(&translator).period_name, "the last day");
    for (itype, icount) in [
        ("Hour", 1),
        ("Day", 1),
        ("Week", 1),
        ("Month", 1),
        ("Year", 1),
        ("Month", 2),
        ("UnknownUnit", 1),
    ] {
        let interval = json!({ "intervalType": itype, "intervalCount": icount });
        let p = resolve_status_page_report_period(
            Some("PreviousCalendarPeriod"),
            Some(&interval),
            None,
            Some("America/New_York"),
            now,
        );
        let texts = p.texts(&translator);
        assert!(!texts.period_name.is_empty());
        let next = compute_next_report_date(
            now - ChronoDuration::days(1),
            Some(&interval),
            Some("America/New_York"),
            now,
        );
        assert!(next > now);
        let _ = parse_recurring_duration(&interval);
    }
    let min_interval = json!({ "intervalType": "Minute", "intervalCount": 5 });
    assert_eq!(
        parse_recurring_duration(&min_interval),
        ChronoDuration::try_minutes(5)
    );
    assert!(parse_recurring_duration(&json!({"intervalType": "Bogus"})).is_none());

    // Precision, merge_time_intervals_secs, round_uptime_percent, TestReportRefusal messages
    assert_eq!(precision_decimals(Some("99% (No Decimal)")), 0);
    assert_eq!(precision_decimals(Some("99.9% (One Decimal)")), 1);
    assert_eq!(precision_decimals(Some("99.999% (Three Decimal)")), 3);
    assert_eq!(precision_decimals(None), 2);
    assert!(round_uptime_percent(0.0, 0.0, 2).is_none());
    assert_eq!(merge_time_intervals_secs(&[]), 0.0);
    assert_eq!(merge_time_intervals_secs(&[(now, now)]), 0.0);
    assert_eq!(
        merge_time_intervals_secs(&[
            (now, now + ChronoDuration::seconds(60)),
            (
                now + ChronoDuration::seconds(30),
                now + ChronoDuration::seconds(90)
            ),
            (
                now + ChronoDuration::seconds(200),
                now + ChronoDuration::seconds(260)
            ),
        ]),
        150.0
    );
    assert!(TestReportRefusal::ProjectBlocked
        .message()
        .contains("blocked"));
    assert!(TestReportRefusal::Archived.message().contains("archived"));
    assert!(TestReportRefusal::Gone
        .message()
        .contains("no longer exists"));

    // Cyclic StatusPageGroup tree promotion in ComputedStatusPageReport::to_template_vars
    let g1 = Uuid::new_v4();
    let g2 = Uuid::new_v4();
    let cyclic = ComputedStatusPageReport {
        total_resources: 1,
        total_incidents: 0,
        has_uptime: false,
        average_uptime_percent: "—".to_string(),
        total_downtime_minutes: None,
        has_groups: true,
        resources: vec![ReportResourceData {
            display_name: "API".to_string(),
            status_page_group_id: Some(g1),
            monitor_ids: Vec::new(),
            uptime_percent: None,
            uptime_percent_as_string: "—".to_string(),
            downtime_secs: 0.0,
            downtime_minutes: None,
            total_incident_count: 0,
            not_monitored_key: Some("Not monitored"),
        }],
        groups: vec![
            ReportGroupRow {
                id: g1,
                name: "Group A".to_string(),
                parent_id: Some(g2),
            },
            ReportGroupRow {
                id: g2,
                name: "Group B".to_string(),
                parent_id: Some(g1),
            },
        ],
        group_metrics: HashMap::new(),
    };
    let tv = cyclic.to_template_vars(&page, &roll1, &translator);
    assert!(tv.contains_key("report"));
}

#[tokio::test]
async fn live_subscriber_notes_timelines_postmortem_channels_reports_and_rollups(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = Utc::now();

    let app = Router::new()
        .route(
            "/sub-hook-ok",
            post(|| async { (StatusCode::OK, Json(json!({"ok": true}))) }),
        )
        .route(
            "/sub-hook-fail",
            post(|| async { (StatusCode::BAD_REQUEST, "nope") }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let proj_id = Uuid::parse_str(
        &seed_row(
            &pool,
            "",
            "Project",
            json!({
                "name": "SubAllProj",
                "enableSmsNotifications": true,
                "smsOrCallCurrentBalanceInUSDCents": 100
            }),
        )
        .await?,
    )?;
    let pid_str = proj_id.to_string();
    let user_id = Uuid::parse_str(
        &seed_row(
            &pool,
            "",
            "User",
            json!({ "email": "rollup@example.com", "name": "Rollup User" }),
        )
        .await?,
    )?;
    let team_id = seed_row(&pool, &pid_str, "Team", json!({ "name": "Ops" })).await?;
    seed_row(
        &pool,
        &pid_str,
        "TeamMember",
        json!({ "teamId": team_id, "userId": user_id, "hasAcceptedInvitation": true }),
    )
    .await?;

    let mon_status = seed_row(
        &pool,
        &pid_str,
        "MonitorStatus",
        json!({ "name": "Operational", "color": "#10b981", "priority": 1 }),
    )
    .await?;
    let mon_id = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "Monitor",
            json!({ "name": "Core API", "monitorType": "API", "currentMonitorStatusId": mon_status }),
        )
        .await?,
    )?;
    let inc_sev = seed_row(
        &pool,
        &pid_str,
        "IncidentSeverity",
        json!({ "name": "Sev1", "color": "#dc2626", "order": 1 }),
    )
    .await?;
    let inc_state = seed_row(
        &pool,
        &pid_str,
        "IncidentState",
        json!({ "name": "Investigating", "color": "#f59e0b", "order": 1 }),
    )
    .await?;
    let sm_state = seed_row(
        &pool,
        &pid_str,
        "ScheduledMaintenanceState",
        json!({ "name": "Scheduled", "color": "#2563eb", "order": 1 }),
    )
    .await?;

    let smtp_cfg_id = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "ProjectSMTPConfig",
            json!({
                "name": "CustomSMTP",
                "hostname": "smtp.example.com",
                "port": 587,
                "username": "u",
                "password": "p",
                "fromEmail": "status@example.com",
                "fromName": "Status"
            }),
        )
        .await?,
    )?;
    // StatusPage + Resource + Private/AllowedDomains + Subscribers (Email, SMS, Webhook ok/fail, invalid Slack/Teams, missing unsubscribe token)
    let page_id = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "StatusPage",
            json!({
                "name": "Main Status",
                "isPublicStatusPage": true,
                "sendSubscriberNotifications": true,
                "enableEmailSubscribers": true,
                "enableSmsSubscribers": true,
                "enableWebhookSubscribers": true,
                "enableSlackSubscribers": true,
                "enableMicrosoftTeamsSubscribers": true,
                "smtpConfigId": smtp_cfg_id,
                "isReportEnabled": true,
                "reportDataInDays": 7,
                "sendNextReportBy": (now - ChronoDuration::minutes(5)).to_rfc3339(),
                "reportRecurringInterval": { "intervalType": "Day", "intervalCount": 1 }
            }),
        )
        .await?,
    )?;
    seed_row(
        &pool,
        &pid_str,
        "StatusPageResource",
        json!({
            "statusPageId": page_id,
            "monitorId": mon_id,
            "displayName": "Core API",
            "order": 1
        }),
    )
    .await?;

    // Subscribers: team-added webhook ok, non-team invalid Slack/Teams, email without unsubscribeToken (triggers minting!)
    seed_row(
        &pool,
        &pid_str,
        "StatusPageSubscriber",
        json!({
            "statusPageId": page_id,
            "subscriberEmail": "sub1@example.com",
            "subscriberWebhook": format!("http://{addr}/sub-hook-ok"),
            "slackIncomingWebhookUrl": "https://not-slack.invalid/hook",
            "microsoftTeamsIncomingWebhookUrl": "https://not-teams.invalid/hook",
            "isAddedByTeam": true,
            "isSubscribedToAllResources": true,
            "isSubscribedToAllEventTypes": true,
            "isSubscriptionConfirmed": true
        }),
    )
    .await?;
    seed_row(
        &pool,
        &pid_str,
        "StatusPageSubscriber",
        json!({
            "statusPageId": page_id,
            "subscriberEmail": "sub1@example.com",
            "subscriberPhone": "+15550001234",
            "isAddedByTeam": false,
            "isSubscribedToAllResources": true,
            "isSubscribedToAllEventTypes": true,
            "isSubscriptionConfirmed": true
        }),
    )
    .await?;

    // Custom templates for Email, Slack, Teams & SMS linked to page
    for (method, body, subj) in [
        (
            "Email",
            "Custom Email: {{incidentTitle}} — {{incidentDescription}}",
            Some("Custom Subject: {{incidentTitle}}"),
        ),
        ("SMS", "Custom SMS: {{incidentTitle}}", None),
        ("Slack", "Custom Slack: **{{incidentTitle}}**", None),
        ("Microsoft Teams", "Custom Teams: {{incidentTitle}}", None),
    ] {
        let tpl_id = seed_row(
            &pool,
            &pid_str,
            "StatusPageSubscriberNotificationTemplate",
            json!({
                "templateName": format!("Tpl-{method}"),
                "eventType": "Subscriber Incident Created",
                "notificationMethod": method,
                "emailSubject": subj,
                "templateBody": body
            }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "StatusPageSubscriberNotificationTemplateStatusPage",
            json!({
                "statusPageId": page_id,
                "statusPageSubscriberNotificationTemplateId": tpl_id
            }),
        )
        .await?;
    }

    let (mail_svc, sent_emails) = capture_mail_service(&pool, false);
    let mut env = EnvSource::new();
    env.set("ALLOW_PRIVATE_NETWORK_WEBHOOKS", "true");
    let mut deps = test_deps(pool.clone()).with_mail_service(Arc::clone(&mail_svc));
    deps.env = Arc::new(env);
    let deadline = JobDeadline::with_timeout(std::time::Duration::from_secs(30));

    // 1. Private-user limited page query_subscribers_batch + allowed_email_domains filter
    let priv_page_id = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "StatusPage",
            json!({
                "name": "Private Status",
                "isPublicStatusPage": false,
                "limitSubscribersToPrivateUsers": true,
                "allowedSubscriberEmailDomains": "acme.com"
            }),
        )
        .await?,
    )?;
    seed_row(
        &pool,
        &pid_str,
        "StatusPagePrivateUser",
        json!({ "statusPageId": priv_page_id, "email": "ok@acme.com" }),
    )
    .await?;
    seed_row(
        &pool,
        &pid_str,
        "StatusPagePrivateUser",
        json!({ "statusPageId": priv_page_id, "email": "nope@other.com" }),
    )
    .await?;
    seed_row(
        &pool,
        &pid_str,
        "StatusPageSubscriber",
        json!({
            "statusPageId": priv_page_id,
            "subscriberEmail": "ok@acme.com",
            "isSubscriptionConfirmed": true,
            "isAddedByTeam": false
        }),
    )
    .await?;
    seed_row(
        &pool,
        &pid_str,
        "StatusPageSubscriber",
        json!({
            "statusPageId": priv_page_id,
            "subscriberEmail": "nope@other.com",
            "isSubscriptionConfirmed": true,
            "isAddedByTeam": false
        }),
    )
    .await?;
    let priv_pages =
        load_status_pages(&pool, "https://ou.test", proj_id, &[priv_page_id], "").await?;
    let batch = query_subscribers_batch(&deps, &priv_pages[0], None).await?;
    assert_eq!(batch.subscribers.len(), 1);
    assert_eq!(batch.subscribers[0].email.as_deref(), Some("ok@acme.com"));

    // 2. Incident: created, postmortem (published & unpublished skip), note created/updated (with InProgress/Pending coordination), state change
    let inc_id = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "Incident",
            json!({
                "title": "API Slowdown",
                "description": "High latency",
                "incidentNumber": 1,
                "incidentSeverityId": inc_sev,
                "currentIncidentStateId": inc_state,
                "isVisibleOnStatusPage": true,
                "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": true,
                "subscriberNotificationStatusOnIncidentCreated": "Pending",
                "showPostmortemOnStatusPage": true,
                "postmortemNote": "Root cause fixed.",
                "notifySubscribersOnPostmortemPublished": true,
                "subscriberNotificationStatusOnPostmortemPublished": "Pending"
            }),
        )
        .await?,
    )?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(inc_id)
        .bind(mon_id)
        .execute(&pool)
        .await?;

    // Unpublished postmortem incident -> check_wait_vs_skip returns Skipped
    let unpub_inc_id = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "Incident",
            json!({
                "title": "No PM",
                "incidentNumber": 2,
                "incidentSeverityId": inc_sev,
                "currentIncidentStateId": inc_state,
                "isVisibleOnStatusPage": true,
                "showPostmortemOnStatusPage": false,
                "notifySubscribersOnPostmortemPublished": true,
                "subscriberNotificationStatusOnPostmortemPublished": "Pending"
            }),
        )
        .await?,
    )?;

    assert_eq!(
        run_subscriber_notification_job(
            &deps,
            &deadline,
            SubscriberNotificationJobKind::IncidentCreated
        )
        .await?,
        2
    );
    assert_eq!(
        run_subscriber_notification_job(
            &deps,
            &deadline,
            SubscriberNotificationJobKind::IncidentPostmortemPublished
        )
        .await?,
        2
    );
    let unpub_pm_st: String = sqlx::query_scalar(
        r#"SELECT "subscriberNotificationStatusOnPostmortemPublished" FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(unpub_inc_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(unpub_pm_st, "Skipped");

    // IncidentPublicNote: createStatus = InProgress (leaves Pending), createStatus = Pending (Skips update), normal note created + state change
    seed_row(
        &pool,
        &pid_str,
        "IncidentPublicNote",
        json!({
            "incidentId": inc_id,
            "note": "Investigating now",
            "isPublished": true,
            "shouldStatusPageSubscribersBeNotifiedOnNoteCreated": true,
            "subscriberNotificationStatusOnNoteCreated": "InProgress",
            "subscriberNotificationStatusOnNoteUpdated": "Pending"
        }),
    )
    .await?;
    seed_row(
        &pool,
        &pid_str,
        "IncidentPublicNote",
        json!({
            "incidentId": inc_id,
            "note": "Pending create note",
            "isPublished": true,
            "shouldStatusPageSubscribersBeNotifiedOnNoteCreated": true,
            "subscriberNotificationStatusOnNoteCreated": "Pending",
            "subscriberNotificationStatusOnNoteUpdated": "Pending"
        }),
    )
    .await?;
    assert_eq!(
        run_subscriber_notification_job(
            &deps,
            &deadline,
            SubscriberNotificationJobKind::IncidentNoteUpdated
        )
        .await?,
        1
    );
    assert_eq!(
        run_subscriber_notification_job(
            &deps,
            &deadline,
            SubscriberNotificationJobKind::IncidentNoteCreated
        )
        .await?,
        1
    );

    seed_row(
        &pool,
        &pid_str,
        "IncidentStateTimeline",
        json!({
            "incidentId": inc_id,
            "incidentStateId": inc_state,
            "shouldStatusPageSubscribersBeNotified": true,
            "subscriberNotificationStatus": "Pending"
        }),
    )
    .await?;
    assert_eq!(
        run_subscriber_notification_job(
            &deps,
            &deadline,
            SubscriberNotificationJobKind::IncidentStateChanged
        )
        .await?,
        1
    );

    // 3. Episode note & state change
    let ep_id = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "IncidentEpisode",
            json!({
                "title": "Edge Outage",
                "isVisibleOnStatusPage": true,
                "incidentSeverityId": inc_sev,
                "currentIncidentStateId": inc_state
            }),
        )
        .await?,
    )?;
    seed_row(
        &pool,
        &pid_str,
        "IncidentEpisodeMember",
        json!({
            "incidentEpisodeId": ep_id,
            "incidentId": inc_id,
            "addedBy": "manual",
            "isFirstMembership": true,
            "isOwnerNotifiedOfIncidentAdded": true
        }),
    )
    .await?;
    seed_row(
        &pool,
        &pid_str,
        "IncidentEpisodePublicNote",
        json!({
            "incidentEpisodeId": ep_id,
            "note": "Episode update",
            "isPublished": true,
            "shouldStatusPageSubscribersBeNotifiedOnNoteCreated": true,
            "subscriberNotificationStatusOnNoteCreated": "Pending"
        }),
    )
    .await?;
    seed_row(
        &pool,
        &pid_str,
        "IncidentEpisodeStateTimeline",
        json!({
            "incidentEpisodeId": ep_id,
            "incidentStateId": inc_state,
            "shouldStatusPageSubscribersBeNotified": true,
            "subscriberNotificationStatus": "Pending"
        }),
    )
    .await?;
    assert_eq!(
        run_subscriber_notification_job(
            &deps,
            &deadline,
            SubscriberNotificationJobKind::EpisodeNoteCreated
        )
        .await?,
        1
    );
    assert_eq!(
        run_subscriber_notification_job(
            &deps,
            &deadline,
            SubscriberNotificationJobKind::EpisodeStateChanged
        )
        .await?,
        1
    );

    // 4. ScheduledMaintenance: future publishOnStatusPageAt (waits!), disabled shouldNotify (skipped), note + state timeline + reminder
    let future_sm = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "ScheduledMaintenance",
            json!({
                "title": "Future Maint",
                "startsAt": now + ChronoDuration::hours(5),
                "endsAt": now + ChronoDuration::hours(6),
                "isVisibleOnStatusPage": true,
                "publishOnStatusPageAt": now + ChronoDuration::hours(1),
                "shouldStatusPageSubscribersBeNotifiedOnEventCreated": true,
                "subscriberNotificationStatusOnEventScheduled": "Pending",
                "currentScheduledMaintenanceStateId": sm_state
            }),
        )
        .await?,
    )?;
    let _ = future_sm;
    let active_sm = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "ScheduledMaintenance",
            json!({
                "title": "Active Maint",
                "startsAt": now + ChronoDuration::hours(2),
                "endsAt": now + ChronoDuration::hours(3),
                "isVisibleOnStatusPage": true,
                "shouldStatusPageSubscribersBeNotifiedOnEventCreated": false,
                "subscriberNotificationStatusOnEventScheduled": "Pending",
                "nextSubscriberNotificationBeforeTheEventAt": now - ChronoDuration::minutes(5),
                "sendSubscriberNotificationsOnBeforeTheEvent": [{ "intervalType": "Hour", "intervalCount": 1 }],
                "currentScheduledMaintenanceStateId": sm_state
            }),
        )
        .await?,
    )?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceStatusPage" ("scheduledMaintenanceId", "statusPageId") VALUES ($1, $2)"#,
    )
    .bind(active_sm)
    .bind(page_id)
    .execute(&pool)
    .await?;
    seed_row(
        &pool,
        &pid_str,
        "ScheduledMaintenancePublicNote",
        json!({
            "scheduledMaintenanceId": active_sm,
            "note": "Starting soon",
            "isPublished": true,
            "shouldStatusPageSubscribersBeNotifiedOnNoteCreated": true,
            "subscriberNotificationStatusOnNoteCreated": "Pending"
        }),
    )
    .await?;
    seed_row(
        &pool,
        &pid_str,
        "ScheduledMaintenanceStateTimeline",
        json!({
            "scheduledMaintenanceId": active_sm,
            "scheduledMaintenanceStateId": sm_state,
            "shouldStatusPageSubscribersBeNotified": true,
            "subscriberNotificationStatus": "Pending"
        }),
    )
    .await?;
    assert_eq!(
        run_subscriber_notification_job(
            &deps,
            &deadline,
            SubscriberNotificationJobKind::ScheduledMaintenanceCreated
        )
        .await?,
        0
    );
    assert_eq!(
        run_subscriber_notification_job(
            &deps,
            &deadline,
            SubscriberNotificationJobKind::ScheduledMaintenanceNoteCreated
        )
        .await?,
        1
    );
    assert_eq!(
        run_subscriber_notification_job(
            &deps,
            &deadline,
            SubscriberNotificationJobKind::ScheduledMaintenanceStateChanged
        )
        .await?,
        1
    );
    assert_eq!(
        send_scheduled_maintenance_subscriber_reminders(&deps, &deadline).await?,
        1
    );

    // 5. Announcements: future showAnnouncementAt (waits), 0 pages (Skipped), disabled shouldNotify (Skipped)
    seed_row(
        &pool,
        &pid_str,
        "StatusPageAnnouncement",
        json!({
            "title": "Future Ann",
            "description": "Later",
            "showAnnouncementAt": now + ChronoDuration::hours(2),
            "shouldStatusPageSubscribersBeNotified": true,
            "subscriberNotificationStatus": "Pending"
        }),
    )
    .await?;
    let no_page_ann = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "StatusPageAnnouncement",
            json!({
                "title": "Orphan Ann",
                "description": "No pages",
                "showAnnouncementAt": now - ChronoDuration::minutes(1),
                "shouldStatusPageSubscribersBeNotified": true,
                "subscriberNotificationStatus": "Pending"
            }),
        )
        .await?,
    )?;
    seed_row(
        &pool,
        &pid_str,
        "StatusPageAnnouncement",
        json!({
            "title": "Disabled Ann",
            "description": "Off",
            "showAnnouncementAt": now - ChronoDuration::minutes(1),
            "shouldStatusPageSubscribersBeNotified": false,
            "subscriberNotificationStatus": "Pending"
        }),
    )
    .await?;
    assert_eq!(
        run_subscriber_notification_job(
            &deps,
            &deadline,
            SubscriberNotificationJobKind::AnnouncementCreated
        )
        .await?,
        1
    );
    let ann_st: String = sqlx::query_scalar(
        r#"SELECT "subscriberNotificationStatus" FROM "StatusPageAnnouncement" WHERE "_id" = $1"#,
    )
    .bind(no_page_ann)
    .fetch_one(&pool)
    .await?;
    assert_eq!(ann_st, "Skipped");

    // 6. Test status page report: Ok + ProjectBlocked / Archived / Gone refusals
    let ok_rep = build_test_status_page_report(
        &pool,
        &mail_svc,
        "https://ou.test",
        proj_id,
        page_id,
        "tester@example.com",
        now,
    )
    .await?;
    assert!(ok_rep.is_ok());

    let arch_page = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "StatusPage",
            json!({ "name": "Arch", "isArchived": true }),
        )
        .await?,
    )?;
    assert_eq!(
        build_test_status_page_report(
            &pool,
            &mail_svc,
            "https://ou.test",
            proj_id,
            arch_page,
            "t@example.com",
            now
        )
        .await?
        .err(),
        Some(TestReportRefusal::Archived)
    );
    assert_eq!(
        build_test_status_page_report(
            &pool,
            &mail_svc,
            "https://ou.test",
            proj_id,
            Uuid::new_v4(),
            "t@example.com",
            now
        )
        .await?
        .err(),
        Some(TestReportRefusal::Gone)
    );
    let blk_proj = Uuid::parse_str(
        &seed_row(
            &pool,
            "",
            "Project",
            json!({ "name": "BlkRep", "isBlocked": true }),
        )
        .await?,
    )?;
    let blk_page = Uuid::parse_str(
        &seed_row(
            &pool,
            &blk_proj.to_string(),
            "StatusPage",
            json!({ "name": "BlkPage" }),
        )
        .await?,
    )?;
    assert_eq!(
        build_test_status_page_report(
            &pool,
            &mail_svc,
            "https://ou.test",
            blk_proj,
            blk_page,
            "t@example.com",
            now
        )
        .await?
        .err(),
        Some(TestReportRefusal::ProjectBlocked)
    );

    // 7. send_unsigned_subscriber_webhook failure path (400 + invalid URL)
    let allow_ssrf = ou_http_kit::ssrf::SsrfPolicy {
        allow_private_networks: true,
        ..ou_http_kit::ssrf::SsrfPolicy::default()
    };
    assert!(
        !send_unsigned_subscriber_webhook(
            &format!("http://{addr}/sub-hook-fail"),
            &json!({}),
            &allow_ssrf
        )
        .await
    );
    assert!(!send_unsigned_subscriber_webhook("not-a-url", &json!({}), &allow_ssrf).await);

    // 8. Email rollups: unverified/non-member Skip + disabled-event Skip + legacy Pending batch flush + passed deadline
    let expired_dl = JobDeadline::none();
    expired_dl.end(DeadlineReason::Timeout("expired".to_string()));
    assert_eq!(flush_due_email_rollups(&deps, &expired_dl).await?, 0);

    // Unverified email -> batch Skipped
    seed_row(
        &pool,
        &pid_str,
        "UserNotificationEmailRollupItem",
        json!({
            "userId": user_id,
            "toEmail": "rollup-unver@example.com",
            "rollupCategory": "incidents",
            "eventType": "Incident Created",
            "subject": "Inc #1",
            "createdAt": now - ChronoDuration::minutes(15)
        }),
    )
    .await?;
    assert_eq!(flush_due_email_rollups(&deps, &deadline).await?, 1);

    // Verify email but disable the eventType -> batch Skipped
    seed_row(
        &pool,
        &pid_str,
        "UserEmail",
        json!({ "userId": user_id, "email": "rollup@example.com", "verificationCode": "1", "isVerified": true }),
    )
    .await?;
    seed_row(
        &pool,
        &pid_str,
        "UserNotificationSetting",
        json!({ "userId": user_id, "eventType": "Other Event", "alertByEmail": true }),
    )
    .await?;
    seed_row(
        &pool,
        &pid_str,
        "UserNotificationEmailRollupItem",
        json!({
            "userId": user_id,
            "toEmail": "rollup@example.com",
            "rollupCategory": "alerts",
            "eventType": "Disabled Event",
            "subject": "Alrt #1",
            "createdAt": now - ChronoDuration::minutes(15)
        }),
    )
    .await?;
    assert_eq!(flush_due_email_rollups(&deps, &deadline).await?, 1);

    // Pre-existing legacy Pending batch -> flushed to Sent!
    let legacy_batch_id = seed_row(
        &pool,
        &pid_str,
        "UserNotificationEmailRollupBatch",
        json!({
            "userId": user_id,
            "toEmail": "rollup-legacy@example.com",
            "status": "Pending",
            "itemCount": 3,
            "claimedAt": now - ChronoDuration::minutes(5),
            "claimEpochStartsAt": now - ChronoDuration::minutes(15)
        }),
    )
    .await?;
    let emails_before = sent_emails.lock().await.len();
    assert_eq!(flush_due_email_rollups(&deps, &deadline).await?, 1);
    assert_eq!(sent_emails.lock().await.len(), emails_before + 1);
    let legacy_st: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "UserNotificationEmailRollupBatch" WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&legacy_batch_id)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!(legacy_st, "Sent");

    // 7. send_unsigned_subscriber_webhook live HTTP 200 OK & 400 retry-exhausted paths
    let loopback_ssrf = ou_http_kit::SsrfPolicy {
        allow_private_networks: true,
        allowlist: ou_http_kit::AllowlistEntry::parse("127.0.0.1")
            .into_iter()
            .collect(),
        ..ou_http_kit::SsrfPolicy::default()
    };
    assert!(
        send_unsigned_subscriber_webhook(
            &format!("http://{addr}/sub-hook-ok"),
            &json!({"ok": true}),
            &loopback_ssrf
        )
        .await
    );
    assert!(
        !send_unsigned_subscriber_webhook(
            &format!("http://{addr}/sub-hook-fail"),
            &json!({"ok": false}),
            &loopback_ssrf
        )
        .await
    );

    // 8. Scoped incidents report (onlyShowScopedIncidents = true) + StatusPageReport:SendReports
    sqlx::query(r#"UPDATE "StatusPage" SET "onlyShowScopedIncidents" = TRUE WHERE "_id" = $1"#)
        .bind(page_id)
        .execute(&pool)
        .await?;
    let scoped_rep = build_test_status_page_report(
        &pool,
        &mail_svc,
        "https://ou.test",
        proj_id,
        page_id,
        "t@example.com",
        now,
    )
    .await?;
    assert!(scoped_rep.is_ok());

    // Run the full StatusPage:SendReportToSubscribers cron job against the due status page!
    let rep_sent = send_status_page_reports(&deps, &deadline).await?;
    assert_eq!(rep_sent, 1);
    assert_eq!(send_status_page_reports(&deps, &expired_dl).await?, 0);

    // 9. event_payload helpers: format_delivery_settlement, check_wait_vs_skip, custom footer/logo/domain URL, blocked project
    let (st_unreached, msg_unreached) = format_delivery_settlement(&Ok(DeliveryReport {
        pages_attempted: 1,
        total_sent: 2,
        total_failed: 1,
        unreached: 3,
    }));
    assert_eq!(st_unreached, "Failed");
    assert!(msg_unreached.contains("3 subscriber(s) were not reached"));
    assert_eq!(
        format_delivery_settlement(&Ok(DeliveryReport {
            pages_attempted: 1,
            total_sent: 0,
            total_failed: 0,
            unreached: 0,
        }))
        .0,
        "Skipped"
    );
    assert_eq!(
        format_delivery_settlement(&Ok(DeliveryReport {
            pages_attempted: 0,
            total_sent: 0,
            total_failed: 0,
            unreached: 0,
        }))
        .0,
        "Skipped"
    );
    assert_eq!(
        format_delivery_settlement(&Err("boom".to_string())).0,
        "Failed"
    );

    let fut_sm = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "ScheduledMaintenance",
            json!({
                "title": "Future SM",
                "currentScheduledMaintenanceStateId": sm_state,
                "startsAt": now + ChronoDuration::hours(2),
                "endsAt": now + ChronoDuration::hours(3),
                "publishOnStatusPageAt": now + ChronoDuration::hours(1)
            }),
        )
        .await?,
    )?;
    assert!(
        check_wait_vs_skip(
            &pool,
            SubscriberNotificationJobKind::ScheduledMaintenanceCreated,
            fut_sm,
            now
        )
        .await
        .0
    );
    assert!(
        !check_wait_vs_skip(
            &pool,
            SubscriberNotificationJobKind::ScheduledMaintenanceCreated,
            Uuid::new_v4(),
            now
        )
        .await
        .0
    );
    let fut_ann = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "StatusPageAnnouncement",
            json!({
                "title": "Future Ann",
                "description": "soon",
                "showAnnouncementAt": now + ChronoDuration::hours(1)
            }),
        )
        .await?,
    )?;
    assert!(
        check_wait_vs_skip(
            &pool,
            SubscriberNotificationJobKind::AnnouncementCreated,
            fut_ann,
            now
        )
        .await
        .0
    );
    assert!(
        !check_wait_vs_skip(
            &pool,
            SubscriberNotificationJobKind::AnnouncementCreated,
            Uuid::new_v4(),
            now
        )
        .await
        .0
    );
    assert!(
        !check_wait_vs_skip(
            &pool,
            SubscriberNotificationJobKind::IncidentPostmortemPublished,
            Uuid::new_v4(),
            now
        )
        .await
        .0
    );
    assert!(
        !check_wait_vs_skip(
            &pool,
            SubscriberNotificationJobKind::IncidentCreated,
            Uuid::new_v4(),
            now
        )
        .await
        .0
    );

    // StatusPageDomain + custom footer + logoFileId + empty/blocked project load_status_pages
    let dom_id = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "Domain",
            json!({ "domain": "acme.test", "domainVerificationText": "verify-123", "isVerified": true }),
        )
        .await?,
    )?;
    seed_row(
        &pool,
        &pid_str,
        "StatusPageDomain",
        json!({
            "statusPageId": page_id,
            "domainId": dom_id,
            "subdomain": "status",
            "fullDomain": "status.acme.test",
            "cnameVerificationToken": "cname-tok-1",
            "isSslProvisioned": true,
            "isCnameVerified": true
        }),
    )
    .await?;
    let logo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "File" ("_id", "version", "file", "name", "fileType", "slug", "isPublic", "projectId")
           VALUES ($1, 1, $2, 'logo.png', 'image/png', 'logo-png', TRUE, $3)"#,
    )
    .bind(logo_id)
    .bind(b"png".as_slice())
    .bind(proj_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "StatusPage"
           SET "logoFileId" = $2,
               "enableCustomSubscriberEmailNotificationFooterText" = TRUE,
               "subscriberEmailNotificationFooterText" = 'Custom Footer Text'
           WHERE "_id" = $1"#,
    )
    .bind(page_id)
    .bind(logo_id)
    .execute(&pool)
    .await?;
    let loaded_pages = load_status_pages(&pool, "https://ou.test", proj_id, &[page_id], "").await?;
    assert_eq!(loaded_pages.len(), 1);
    assert_eq!(loaded_pages[0].url, "https://status.acme.test");
    assert_eq!(loaded_pages[0].footer_text, "Custom Footer Text");
    assert!(loaded_pages[0]
        .logo_url
        .ends_with(&format!("/status-page-api/logo/{page_id}")));
    assert!(
        load_status_pages(&pool, "https://ou.test", proj_id, &[], "")
            .await?
            .is_empty()
    );

    server.abort();
    Ok(())
}

#[test]
fn report_schedule_date_math_covers_dst_gaps_all_intervals_and_overflow_guards() {
    let ny: ou_tz::Tz = "America/New_York".parse().unwrap_or(ou_tz::UTC);
    let now = chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 6, 15, 12, 0, 0)
        .single()
        .unwrap_or_else(Utc::now);

    // 1. add_calendar_days_tz: negative days, overflow (i64::MAX / i64::MIN), spring-forward gap (2026-03-07 02:30 + 1 day in NY)
    let ny_pre_dst = chrono::TimeZone::with_ymd_and_hms(&ny, 2026, 3, 7, 2, 30, 0)
        .earliest()
        .unwrap_or_else(|| now.with_timezone(&ny));
    let jumped = add_calendar_days_tz(ny_pre_dst, 1);
    assert!(jumped > ny_pre_dst);
    let back = add_calendar_days_tz(ny_pre_dst, -3);
    assert!(back < ny_pre_dst);
    let _ = add_calendar_days_tz(ny_pre_dst, i64::MAX);
    let _ = add_calendar_days_tz(ny_pre_dst, i64::MIN);

    // 2. add_months_tz: spring-forward gap (2026-02-08 02:30 + 1 month in NY) & overflow (i32::MAX / i32::MIN)
    let ny_feb = chrono::TimeZone::with_ymd_and_hms(&ny, 2026, 2, 8, 2, 30, 0)
        .earliest()
        .unwrap_or_else(|| now.with_timezone(&ny));
    let mar_jumped = add_months_tz(ny_feb, 1);
    assert!(mar_jumped > ny_feb);
    let _ = add_months_tz(ny_feb, i32::MAX);
    let _ = add_months_tz(ny_feb, i32::MIN);

    // 3. compute_next_report_date across Hour, Day, Week, Month, Year, unknown, future anchor, and >2000-step cap
    let past = now - ChronoDuration::hours(5);
    for unit in ["Hour", "Day", "Week", "Month", "Year", "Custom"] {
        let interval = json!({
            "_type": "Recurring",
            "value": { "intervalType": unit, "intervalCount": { "_type": "PositiveNumber", "value": 1 } }
        });
        let next = compute_next_report_date(past, Some(&interval), Some("America/New_York"), now);
        assert!(next > now, "unit={unit}");
    }
    let future = now + ChronoDuration::days(2);
    assert_eq!(compute_next_report_date(future, None, None, now), future);
    let ancient = now - ChronoDuration::days(365);
    let hour_iv = json!({ "intervalType": "Hour", "intervalCount": 1 });
    assert!(compute_next_report_date(ancient, Some(&hour_iv), None, now) > now);
    assert!(compute_initial_next_report_date(None, Some(&hour_iv), None, now) > now);
    assert!(compute_initial_next_report_date(Some(past), Some(&hour_iv), None, now) > now);
}

#[tokio::test]
async fn subscriber_mod_helpers_cover_colors_markdown_templates_domains_and_slots() {
    // contrast_text_color: 3-char hex, dark/light, invalid length, invalid chars, non-ASCII
    assert_eq!(contrast_text_color("#fff"), "#000000");
    assert_eq!(contrast_text_color("#000"), "#ffffff");
    assert_eq!(contrast_text_color("#zzz"), "#ffffff");
    assert_eq!(contrast_text_color("#12345z"), "#ffffff");
    assert_eq!(contrast_text_color("#1234"), "#ffffff");
    assert_eq!(contrast_text_color("#éééééé"), "#ffffff");

    // markdown_to_slack_mrkdwn: code fence, ATX headings, inline code, strike, mailto, unsafe scheme
    let md = "# Heading **Bold**\n```rust\n**keep**\n```\nUse `**code**` and ~~old~~ [mail](mailto:a@b.com) [bad](javascript:alert(1))";
    let slack = markdown_to_slack_mrkdwn(md);
    assert!(slack.contains("*Heading *Bold**"));
    assert!(slack.contains("**keep**"));
    assert!(slack.contains("`**code**`"));
    assert!(slack.contains("~old~"));
    assert!(slack.contains("<mailto:a@b.com|mail>"));
    assert!(!slack.contains("<javascript:"));

    // variable_text / compile_plain_template: Null, Bool, Number, nested path, Object ignored
    let mut vars = Map::new();
    vars.insert("empty".into(), Value::Null);
    vars.insert("flag".into(), json!(true));
    vars.insert("count".into(), json!(42));
    vars.insert("obj".into(), json!({ "nested": "ok" }));
    assert_eq!(
        compile_plain_template(
            "{{empty}}|{{flag}}|{{count}}|{{obj.nested}}|{{obj}}|{{missing}}",
            &vars
        ),
        "|true|42|ok|{{obj}}|{{missing}}"
    );

    // parse_subscriber_timezones & email_matches_allowed_domains & normalize_phone_key
    let tzs = parse_subscriber_timezones(Some(&json!([
        "UTC",
        { "value": "America/New_York" },
        "UTC",
        "Not/A_Zone"
    ])));
    assert_eq!(tzs, vec!["UTC".to_string(), "America/New_York".to_string()]);
    assert!(email_matches_allowed_domains("a@b.com", &[]));
    assert!(!email_matches_allowed_domains(
        "no-at-sign",
        &["b.com".into()]
    ));
    assert!(email_matches_allowed_domains(
        "a@sub.b.com",
        &["b.com".into()]
    ));
    assert_eq!(normalize_phone_key(" +1 (415) 555-1234 "), "+14155551234");
    assert!(is_valid_hex64(&mint_unsubscribe_token()));

    // max_concurrent_sends_per_project_from_env warning path
    let mut bad_env = ou_config::EnvSource::new();
    bad_env.set(
        SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT_ENV,
        "not-a-number",
    );
    assert_eq!(
        max_concurrent_sends_per_project_from_env(&bad_env),
        DEFAULT_MAX_CONCURRENT_SENDS_PER_PROJECT
    );

    // take_project_slot Busy + release_project_slot(None) against live Valkey!
    if let Ok(vk_url) = std::env::var("OU_TEST_VALKEY_URL") {
        if let Ok(vk) = ou_cache::ValkeyCacheBackend::connect(&vk_url).await {
            let sem = ou_cache::redis_semaphore::Semaphore::new(vk.client().clone());
            let pid = Uuid::new_v4();
            let p1 = take_project_slot(&sem, "TestJob", pid, 1).await;
            assert!(matches!(p1, ProjectSlotOutcome::Acquired(Some(_))));
            let p2 = take_project_slot(&sem, "TestJob", pid, 1).await;
            assert!(matches!(p2, ProjectSlotOutcome::Busy));
            release_project_slot(&sem, None, "TestJob", pid).await;
            if let ProjectSlotOutcome::Acquired(held) = p1 {
                release_project_slot(&sem, held, "TestJob", pid).await;
            }
        }
    }

    // build_subscriber_webhook_payload for AnnouncementCreated & ScheduledMaintenanceNoteCreated
    let dummy_page = LoadedStatusPage {
        id: Uuid::new_v4(),
        project_id: Uuid::new_v4(),
        name: "Acme Status".into(),
        is_public: true,
        url: "https://status.acme.test".into(),
        logo_url: String::new(),
        footer_text: "Footer".into(),
        default_language: "en".into(),
        smtp_config_id: None,
        call_sms_config_id: None,
        send_subscriber_notifications: true,
        allow_choose_resources: false,
        allow_choose_event_types: false,
        limit_to_private_users: false,
        allowed_email_domains: Vec::new(),
        subscriber_timezones: Vec::new(),
        only_show_scoped_incidents: false,
    };
    let ann_payload = EventNotificationPayload {
        project_id: dummy_page.project_id,
        title: "Planned Upgrade".into(),
        description_markdown: "Upgrading storage".into(),
        summary_markdown: "Upgrading storage".into(),
        details_path: "/announcements/1".into(),
        incident_number: String::new(),
        severity_name: None,
        severity_color: None,
        state_name: None,
        state_color: None,
        note_markdown: None,
        postmortem_markdown: None,
        posted_at: None,
        starts_at: None,
        ends_at: None,
        incident_labels: Vec::new(),
        incident_custom_fields: IncidentCustomFields::default(),
        monitor_ids: Vec::new(),
        incident_reaches: None,
        explicit_page_ids: None,
        already_notified_pages: HashSet::new(),
        incident_id: None,
        episode_id: None,
        scheduled_maintenance_id: None,
        announcement_id: Some(Uuid::new_v4()),
    };
    let ann_wh = build_subscriber_webhook_payload(
        SubscriberNotificationJobKind::AnnouncementCreated,
        &dummy_page,
        &ann_payload,
        "API, DB",
        "https://status.acme.test/announcements/1",
        "https://status.acme.test/unsub",
    );
    assert_eq!(
        ann_wh["data"]["announcementTitle"],
        json!("Planned Upgrade")
    );
    assert_eq!(ann_wh["data"]["resourcesAffected"], json!("API, DB"));

    let mut sm_payload = ann_payload;
    sm_payload.announcement_id = None;
    sm_payload.scheduled_maintenance_id = Some(Uuid::new_v4());
    sm_payload.state_name = Some("Ongoing".into());
    sm_payload.note_markdown = Some("Halfway done".into());
    sm_payload.starts_at = Some(Utc::now());
    sm_payload.ends_at = Some(Utc::now() + ChronoDuration::hours(1));
    let sm_wh = build_subscriber_webhook_payload(
        SubscriberNotificationJobKind::ScheduledMaintenanceNoteCreated,
        &dummy_page,
        &sm_payload,
        "API",
        "https://status.acme.test/sm/1",
        "https://status.acme.test/unsub",
    );
    assert_eq!(sm_wh["data"]["note"], json!("Halfway done"));
}

/// Regression test for #16304: when status page subscriber delivery fails for
/// `IncidentPublicNote` (`IncidentNoteCreated`) or `IncidentStateTimeline`
/// (`IncidentStateChanged`), the failed-delivery `IncidentFeed` row is written
/// AND posted to the incident's workspace channels via `RecordFeeds::write` +
/// `.posted()`. Successful note sends and failed `IncidentCreated` sends write
/// the `IncidentFeed` row without posting to workspace channels (Node parity).
#[tokio::test]
async fn live_pg_failed_note_and_state_subscriber_delivery_posts_workspace_notification(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    // Start a mock Slack API server that captures every `chat.postMessage` call.
    type SlackPosts = Arc<TokioMutex<Vec<(String, String)>>>;
    let slack_posts: SlackPosts = Arc::new(TokioMutex::new(Vec::new()));
    let slack_app = Router::new()
        .route(
            "/api/{method}",
            post(
                |AxumPath(method): AxumPath<String>,
                 AxumState(posts): AxumState<SlackPosts>,
                 body: Bytes| async move {
                    let sent: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    match method.as_str() {
                        "chat.postMessage" => {
                            let channel = sent["channel"].as_str().unwrap_or_default().to_string();
                            posts.lock().await.push((channel, sent.to_string()));
                            Json(json!({
                                "ok": true,
                                "channel": sent["channel"],
                                "ts": "1700000000.000100",
                            }))
                        }
                        "conversations.members" => {
                            Json(json!({ "ok": true, "members": ["U_BOT"] }))
                        }
                        "conversations.list" => Json(json!({
                            "ok": true,
                            "channels": [{ "id": "C_INC", "name": "c_inc" }],
                        })),
                        _ => Json(json!({ "ok": true })),
                    }
                },
            ),
        )
        .with_state(Arc::clone(&slack_posts));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let slack_addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, slack_app).await;
    });
    let slack_url = format!("http://{slack_addr}/api");

    let base_deps = test_deps(pool.clone());
    let live_messaging = Arc::new(
        LiveWorkspaceMessaging::new(
            pool.clone(),
            Arc::clone(&base_deps.service),
            "https://oneuptime.test",
        )
        .with_slack_client(SlackClient::new(slack_url, false)),
    );

    let (failing_mail, _failed_sent) = capture_mail_service(&pool, true);
    let (ok_mail, ok_sent) = capture_mail_service(&pool, false);
    let failing_deps = base_deps
        .clone()
        .with_mail_service(failing_mail)
        .with_workspace_messaging(Arc::clone(&live_messaging)
            as Arc<dyn ou_db_pg::workspace_messaging::WorkspaceMessaging>);
    let ok_deps = base_deps
        .with_mail_service(ok_mail)
        .with_workspace_messaging(live_messaging);

    // Seed project, Slack workspace auth token, and Incident notification rule.
    let project_id = Uuid::new_v4();
    let project_str = project_id.to_string();
    seed_row(
        &pool,
        &project_str,
        "Project",
        json!({ "_id": project_id, "name": "WsNotif Co", "slug": format!("ws-{}", project_id.simple()) }),
    )
    .await?;
    let auth_token = json!({
        "projectId": project_id.to_string(),
        "workspaceType": "Slack",
        "workspaceProjectId": "T_WS",
        "authToken": "xoxb-ws",
        "miscData": { "botUserId": "U_BOT" },
    });
    failing_deps
        .service
        .create(
            find_table("WorkspaceProjectAuthToken").ok_or("WorkspaceProjectAuthToken")?,
            auth_token.as_object().cloned().unwrap_or_default(),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationRule"
             ("_id", "projectId", "name", "eventType", "workspaceType", "notificationRule", "version")
           VALUES ($1, $2, 'All Incidents', 'Incident', 'Slack', $3, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({
        "shouldPostToExistingChannel": true,
        "existingChannelNames": "c_inc",
    }))
    .execute(&pool)
    .await?;

    // Seed monitor, status page, status page resource, and confirmed email subscriber.
    let mon_status = Uuid::new_v4();
    seed_row(
        &pool,
        &project_str,
        "MonitorStatus",
        json!({
            "_id": mon_status,
            "projectId": project_id,
            "name": "Operational",
            "slug": format!("op-{}", mon_status.simple()),
            "color": "#2ab57d",
            "priority": 1,
            "isOperationalState": true
        }),
    )
    .await?;
    let monitor_id = Uuid::new_v4();
    seed_row(
        &pool,
        &project_str,
        "Monitor",
        json!({
            "_id": monitor_id,
            "projectId": project_id,
            "name": "Checkout API",
            "slug": format!("mon-{}", monitor_id.simple()),
            "monitorType": "Manual",
            "currentMonitorStatusId": mon_status
        }),
    )
    .await?;
    let page_id = Uuid::new_v4();
    seed_row(
        &pool,
        &project_str,
        "StatusPage",
        json!({
            "_id": page_id,
            "projectId": project_id,
            "name": "Acme Status",
            "slug": format!("sp-{}", page_id.simple()),
            "isPublicStatusPage": true,
            "enableEmailSubscribers": true,
            "sendSubscriberNotifications": true,
            "showIncidentsOnStatusPage": true
        }),
    )
    .await?;
    seed_row(
        &pool,
        &project_str,
        "StatusPageResource",
        json!({
            "_id": Uuid::new_v4(),
            "projectId": project_id,
            "statusPageId": page_id,
            "monitorId": monitor_id,
            "displayName": "Checkout API",
            "order": 1
        }),
    )
    .await?;
    seed_row(
        &pool,
        &project_str,
        "StatusPageSubscriber",
        json!({
            "_id": Uuid::new_v4(),
            "projectId": project_id,
            "statusPageId": page_id,
            "subscriberEmail": "reader@acme.test",
            "isSubscriptionConfirmed": true,
            "isUnsubscribed": false,
            "sendYouHaveSubscribedMessage": false
        }),
    )
    .await?;

    let sev_id = Uuid::new_v4();
    seed_row(
        &pool,
        &project_str,
        "IncidentSeverity",
        json!({
            "_id": sev_id,
            "projectId": project_id,
            "name": "Critical",
            "slug": format!("crit-{}", sev_id.simple()),
            "color": "#ef4444",
            "order": 1
        }),
    )
    .await?;
    let state_id = Uuid::new_v4();
    seed_row(
        &pool,
        &project_str,
        "IncidentState",
        json!({
            "_id": state_id,
            "projectId": project_id,
            "name": "Investigating",
            "slug": format!("inv-{}", state_id.simple()),
            "color": "#f59e0b",
            "order": 1,
            "isCreatedState": true
        }),
    )
    .await?;
    let incident_id = Uuid::new_v4();
    seed_row(
        &pool,
        &project_str,
        "Incident",
        json!({
            "_id": incident_id,
            "projectId": project_id,
            "title": "Checkout 500s",
            "description": "Elevated 500 errors",
            "incidentNumber": 42,
            "incidentNumberWithPrefix": "INC-42",
            "currentIncidentStateId": state_id,
            "incidentSeverityId": sev_id,
            "isVisibleOnStatusPage": true,
            "subscriberNotificationStatusOnIncidentCreated": "Success"
        }),
    )
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(incident_id)
        .bind(monitor_id)
        .execute(&pool)
        .await?;

    // 1. IncidentPublicNote with failing email transport -> IncidentFeed (red) + Slack workspace post!
    let fail_note_id = Uuid::new_v4();
    seed_row(
        &pool,
        &project_str,
        "IncidentPublicNote",
        json!({
            "_id": fail_note_id,
            "projectId": project_id,
            "incidentId": incident_id,
            "note": "Mitigation underway",
            "postedAt": Utc::now(),
            "shouldStatusPageSubscribersBeNotifiedOnNoteCreated": true,
            "subscriberNotificationStatusOnNoteCreated": "Pending"
        }),
    )
    .await?;
    let processed_note_fail = run_subscriber_notification_job(
        &failing_deps,
        &JobDeadline::none(),
        SubscriberNotificationJobKind::IncidentNoteCreated,
    )
    .await?;
    assert_eq!(processed_note_fail, 1);

    let note_status: String = sqlx::query_scalar(
        r#"SELECT "subscriberNotificationStatusOnNoteCreated" FROM "IncidentPublicNote" WHERE "_id" = $1"#,
    )
    .bind(fail_note_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(note_status, "Failed");

    let note_feeds: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "displayColor", "feedInfoInMarkdown" FROM "IncidentFeed"
           WHERE "incidentId" = $1 AND "incidentFeedEventType" = 'SubscriberNotificationSent'
           ORDER BY "createdAt" ASC"#,
    )
    .bind(incident_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(note_feeds.len(), 1);
    assert_eq!(note_feeds[0].0, "#ef4444");
    assert!(
        note_feeds[0].1.contains("1 failed"),
        "expected failure summary in feed, got: {}",
        note_feeds[0].1
    );
    {
        let posts = slack_posts.lock().await;
        assert_eq!(
            posts.len(),
            1,
            "failed IncidentPublicNote delivery must post workspace notification"
        );
        assert_eq!(posts[0].0, "C_INC");
        assert!(
            posts[0].1.contains("1 failed"),
            "workspace post must carry failed-delivery feed text: {}",
            posts[0].1
        );
    }

    // 2. IncidentStateTimeline with failing email transport -> IncidentFeed (red) + Slack workspace post!
    let fail_tl_id = Uuid::new_v4();
    seed_row(
        &pool,
        &project_str,
        "IncidentStateTimeline",
        json!({
            "_id": fail_tl_id,
            "projectId": project_id,
            "incidentId": incident_id,
            "incidentStateId": state_id,
            "startsAt": Utc::now(),
            "shouldStatusPageSubscribersBeNotified": true,
            "subscriberNotificationStatus": "Pending"
        }),
    )
    .await?;
    let processed_tl_fail = run_subscriber_notification_job(
        &failing_deps,
        &JobDeadline::none(),
        SubscriberNotificationJobKind::IncidentStateChanged,
    )
    .await?;
    assert_eq!(processed_tl_fail, 1);

    let tl_status: String = sqlx::query_scalar(
        r#"SELECT "subscriberNotificationStatus" FROM "IncidentStateTimeline" WHERE "_id" = $1"#,
    )
    .bind(fail_tl_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(tl_status, "Failed");
    {
        let posts = slack_posts.lock().await;
        assert_eq!(
            posts.len(),
            2,
            "failed IncidentStateTimeline delivery must post workspace notification"
        );
        assert_eq!(posts[1].0, "C_INC");
        assert!(posts[1].1.contains("1 failed"));
    }

    // 3. IncidentPublicNote with succeeding email transport -> IncidentFeed (blue), NO workspace post!
    let ok_note_id = Uuid::new_v4();
    seed_row(
        &pool,
        &project_str,
        "IncidentPublicNote",
        json!({
            "_id": ok_note_id,
            "projectId": project_id,
            "incidentId": incident_id,
            "note": "All systems recovered",
            "postedAt": Utc::now(),
            "shouldStatusPageSubscribersBeNotifiedOnNoteCreated": true,
            "subscriberNotificationStatusOnNoteCreated": "Pending"
        }),
    )
    .await?;
    let processed_note_ok = run_subscriber_notification_job(
        &ok_deps,
        &JobDeadline::none(),
        SubscriberNotificationJobKind::IncidentNoteCreated,
    )
    .await?;
    assert_eq!(processed_note_ok, 1);
    assert_eq!(ok_sent.lock().await.len(), 1);
    assert_eq!(
        slack_posts.lock().await.len(),
        2,
        "successful IncidentPublicNote delivery must NOT post workspace notification"
    );

    // 4. IncidentCreated with failing email transport -> IncidentFeed (red), NO workspace post (Node parity)!
    let incident2_id = Uuid::new_v4();
    seed_row(
        &pool,
        &project_str,
        "Incident",
        json!({
            "_id": incident2_id,
            "projectId": project_id,
            "title": "Latency spike",
            "description": "P99 elevated",
            "incidentNumber": 43,
            "incidentNumberWithPrefix": "INC-43",
            "currentIncidentStateId": state_id,
            "incidentSeverityId": sev_id,
            "isVisibleOnStatusPage": true,
            "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": true,
            "subscriberNotificationStatusOnIncidentCreated": "Pending"
        }),
    )
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(incident2_id)
        .bind(monitor_id)
        .execute(&pool)
        .await?;
    let processed_inc_fail = run_subscriber_notification_job(
        &failing_deps,
        &JobDeadline::none(),
        SubscriberNotificationJobKind::IncidentCreated,
    )
    .await?;
    assert_eq!(processed_inc_fail, 1);

    let inc2_feed_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentFeed"
           WHERE "incidentId" = $1 AND "incidentFeedEventType" = 'SubscriberNotificationSent' AND "displayColor" = '#ef4444'"#,
    )
    .bind(incident2_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(inc2_feed_count, 1);
    assert_eq!(
        slack_posts.lock().await.len(),
        2,
        "failed IncidentCreated delivery must NOT post workspace notification"
    );

    Ok(())
}

/// Regression test for A5-T3-09:
/// When `ALLOW_PRIVATE_NETWORK_WEBHOOKS=false` and `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST=127.0.0.1`,
/// team-added status page webhook subscribers (`isAddedByTeam = true`) targeting 127.0.0.1 MUST
/// succeed, while visitor-added subscribers (`isAddedByTeam = false`) targeting 127.0.0.1 MUST
/// remain blocked.
#[tokio::test]
async fn live_audit5_subscriber_webhook_honors_private_network_allowlist_for_team_only(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_pg_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

    // Local loopback HTTP sink capturing which paths received webhook deliveries.
    let hits: Arc<TokioMutex<Vec<String>>> = Arc::new(TokioMutex::new(Vec::new()));
    let sink_app = Router::new()
        .route(
            "/{kind}",
            post(
                |AxumPath(kind): AxumPath<String>,
                 AxumState(hits): AxumState<Arc<TokioMutex<Vec<String>>>>,
                 _body: Bytes| async move {
                    hits.lock().await.push(kind);
                    StatusCode::OK
                },
            ),
        )
        .with_state(Arc::clone(&hits));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let sink_task = tokio::spawn(async move {
        let _ = axum::serve(listener, sink_app).await;
    });

    let env = Arc::new(EnvSource::from_pairs([
        ("ALLOW_PRIVATE_NETWORK_WEBHOOKS", "false"),
        ("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1"),
    ]));
    let deps = test_deps(pool.clone()).with_env(env);

    let project_id = Uuid::new_v4();
    let project_str = project_id.to_string();
    let monitor_id = Uuid::new_v4();
    let page_id = Uuid::new_v4();
    let state_id = Uuid::new_v4();
    let sev_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();

    let mon_status_id = Uuid::new_v4();
    seed_row(&pool, &project_str, "Project", json!({ "_id": project_id, "name": "A5-WH" })).await?;
    seed_row(
        &pool,
        &project_str,
        "MonitorStatus",
        json!({
            "_id": mon_status_id,
            "name": "Operational",
            "color": "#00ff00",
            "isOperationalState": true,
            "priority": 1
        }),
    )
    .await?;
    seed_row(
        &pool,
        &project_str,
        "Monitor",
        json!({
            "_id": monitor_id,
            "name": "API",
            "monitorType": "Website",
            "currentMonitorStatusId": mon_status_id
        }),
    )
    .await?;
    seed_row(
        &pool,
        &project_str,
        "StatusPage",
        json!({
            "_id": page_id,
            "name": "Acme Status",
            "pageTitle": "Acme Status",
            "enableWebhookSubscribers": true,
            "showIncidentsOnStatusPage": true,
            "sendNextIncidentNotificationAfterInMinutes": 60
        }),
    )
    .await?;
    seed_row(
        &pool,
        &project_str,
        "StatusPageResource",
        json!({
            "statusPageId": page_id,
            "monitorId": monitor_id,
            "displayName": "API",
            "order": 1
        }),
    )
    .await?;
    seed_row(
        &pool,
        &project_str,
        "StatusPageSubscriber",
        json!({
            "statusPageId": page_id,
            "subscriberWebhook": format!("http://{addr}/team-hook"),
            "isAddedByTeam": true,
            "isSubscriptionConfirmed": true,
            "isUnsubscribed": false,
            "isSubscribedToAllResources": true,
            "isSubscribedToAllEventTypes": true
        }),
    )
    .await?;
    seed_row(
        &pool,
        &project_str,
        "StatusPageSubscriber",
        json!({
            "statusPageId": page_id,
            "subscriberWebhook": format!("http://{addr}/visitor-hook"),
            "isAddedByTeam": false,
            "isSubscriptionConfirmed": true,
            "isUnsubscribed": false,
            "isSubscribedToAllResources": true,
            "isSubscribedToAllEventTypes": true
        }),
    )
    .await?;
    seed_row(&pool, &project_str, "IncidentState", json!({ "_id": state_id, "name": "Investigating", "color": "#ff0000", "order": 1, "isCreatedState": true })).await?;
    seed_row(&pool, &project_str, "IncidentSeverity", json!({ "_id": sev_id, "name": "Sev1", "color": "#ff0000", "order": 1 })).await?;
    seed_row(
        &pool,
        &project_str,
        "Incident",
        json!({
            "_id": inc_id,
            "title": "Allowlist Webhook Test",
            "description": "Testing PRIVATE_NETWORK_WEBHOOK_ALLOWLIST",
            "incidentNumber": 1,
            "incidentNumberWithPrefix": "INC-1",
            "currentIncidentStateId": state_id,
            "incidentSeverityId": sev_id,
            "isVisibleOnStatusPage": true,
            "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": true,
            "subscriberNotificationStatusOnIncidentCreated": "Pending"
        }),
    )
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(inc_id)
        .bind(monitor_id)
        .execute(&pool)
        .await?;

    let processed = run_subscriber_notification_job(
        &deps,
        &JobDeadline::none(),
        SubscriberNotificationJobKind::IncidentCreated,
    )
    .await?;
    assert_eq!(processed, 1);

    let received = hits.lock().await.clone();
    assert_eq!(
        received,
        vec!["team-hook".to_string()],
        "team-added allowlisted webhook must deliver while visitor-added loopback webhook stays blocked"
    );
    sink_task.abort();
    Ok(())
}
